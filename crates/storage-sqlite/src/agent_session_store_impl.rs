impl AgentSessionStore for SqliteWorkspaceStore {
    fn start_conversation_agent_session(
        &self,
        mut start: ConversationAgentSessionStart,
    ) -> Result<CommittedAgentSession, StoreError> {
        start.session.started_at = canonicalize_utc_timestamp(&start.session.started_at)?;
        if let Some(last_event_at) = start.session.last_event_at.as_mut() {
            *last_event_at = canonicalize_utc_timestamp(last_event_at)?;
        }
        if let Some(Value::String(reported_at)) = start.event.payload.get_mut("reported_at") {
            *reported_at = canonicalize_utc_timestamp(reported_at)?;
        }
        let session = &start.session;
        if start.request.principal_id.trim().is_empty()
            || !valid_shared_idempotency_key(&start.request.request_id)
            || !start.request.request_payload.is_object()
            || session.workspace_id.trim().is_empty()
            || session.agent_session_id.trim().is_empty()
            || session.scope_kind != "CONVERSATION"
            || session.conversation_id.as_deref().is_none_or(str::is_empty)
            || session
                .conversation_turn_id
                .as_deref()
                .is_none_or(str::is_empty)
            || session.task_id.is_some()
            || session.task_spec_revision.is_some()
            || session.attempt_id.is_some()
            || session.agent_binding_id.trim().is_empty()
            || session.endpoint_id.trim().is_empty()
            || session.runtime_id.trim().is_empty()
            || session.runtime_incarnation_id.trim().is_empty()
            || session.status != "STARTING"
            || session.version != 1
            || session.last_event_at.as_deref() != Some(session.started_at.as_str())
            || session.closed_at.is_some()
            || start.event.workspace_id != session.workspace_id
            || start.event.entity_type != "AgentSession"
            || start.event.entity_id != session.agent_session_id
            || start.event.event_type != "agent.session.starting.v1"
            || start.event.schema_version != 1
            || start.event.entity_revision != 1
            || start.event.payload
                != json!({
                    "agent_session_id": session.agent_session_id,
                    "scope": {
                        "kind":"CONVERSATION",
                        "conversation_id":session.conversation_id,
                        "conversation_turn_id":session.conversation_turn_id
                    },
                    "task_spec_revision":null,
                    "agent_binding_id":session.agent_binding_id,
                    "endpoint_id":session.endpoint_id,
                    "runtime_id":session.runtime_id,
                    "runtime_incarnation_id":session.runtime_incarnation_id,
                    "session_state":"STARTING",
                    "reported_at":session.started_at
                })
        {
            return Err(StoreError::Invalid(
                "Conversation AgentSession start identity or event is inconsistent".to_owned(),
            ));
        }
        let blobs = Arc::clone(&self.inner.blobs);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply_sender.send(start_conversation_agent_session_transaction(
                        connection,
                        blobs.as_ref(),
                        start,
                    ));
                }),
            },
            reply_receiver,
        )
    }

    fn mark_starting_conversation_agent_session_lost(
        &self,
        mut transition: MarkStartingConversationAgentSessionLost,
    ) -> Result<CommittedAgentSession, StoreError> {
        transition.occurred_at = canonicalize_utc_timestamp(&transition.occurred_at)?;
        if transition.workspace_id.trim().is_empty()
            || transition.agent_session_id.trim().is_empty()
            || transition.expected_version == 0
        {
            return Err(StoreError::Invalid(
                "Conversation AgentSession lost identity is invalid".to_owned(),
            ));
        }
        let current = self
            .get_agent_session(&transition.workspace_id, &transition.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if current.scope_kind != "CONVERSATION"
            || current.status != "STARTING"
            || current.version != transition.expected_version
        {
            return Err(StoreError::Conflict {
                expected: Some(transition.expected_version),
                actual: Some(current.version),
            });
        }
        let next_version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        let mut next = current;
        next.status = "LOST".to_owned();
        next.last_event_at = Some(transition.occurred_at.clone());
        next.closed_at = Some(transition.occurred_at.clone());
        next.version = next_version;
        if transition.event.workspace_id != next.workspace_id
            || transition.event.entity_type != "AgentSession"
            || transition.event.entity_id != next.agent_session_id
            || transition.event.event_type != "agent.session.lost.v1"
            || transition.event.schema_version != 1
            || transition.event.entity_revision != next.version
            || transition.event.payload
                != json!({
                    "agent_session_id":next.agent_session_id,
                    "scope":{
                        "kind":"CONVERSATION",
                        "conversation_id":next.conversation_id,
                        "conversation_turn_id":next.conversation_turn_id
                    },
                    "task_spec_revision":null,
                    "agent_binding_id":next.agent_binding_id,
                    "endpoint_id":next.endpoint_id,
                    "runtime_id":next.runtime_id,
                    "runtime_incarnation_id":next.runtime_incarnation_id,
                    "session_state":"LOST",
                    "reported_at":transition.occurred_at
                })
        {
            return Err(StoreError::Invalid(
                "Conversation AgentSession lost event is inconsistent".to_owned(),
            ));
        }
        let bytes = canonical_json(&next)?;
        let blob = self.inner.blobs.put(
            &next.workspace_id,
            BlobPurpose::AggregateState,
            &bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if blob.size_bytes != bytes.len() as u64
            || self
                .inner
                .blobs
                .get(&next.workspace_id, BlobPurpose::AggregateState, &blob)?
                != bytes
        {
            return Err(StoreError::Integrity(
                "AgentSession lost state failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: next.version,
            record_schema_version: 1,
        };
        let generic_transition = MarkStartingAgentSessionLost {
            workspace_id: transition.workspace_id,
            agent_session_id: transition.agent_session_id,
            expected_version: transition.expected_version,
            occurred_at: transition.occurred_at,
            event: transition.event,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply_sender.send(mark_starting_agent_session_lost_transaction(
                        connection,
                        generic_transition,
                        next,
                        state_ref,
                        "CONVERSATION",
                    ));
                }),
            },
            reply_receiver,
        )
    }

    fn list_starting_conversation_agent_sessions(
        &self,
        workspace_id: &str,
        after_agent_session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AgentSessionRecord>, StoreError> {
        if workspace_id.trim().is_empty()
            || after_agent_session_id.is_some_and(|cursor| cursor.trim().is_empty())
            || !(1..=100).contains(&limit)
        {
            return Err(StoreError::Invalid(
                "Conversation AgentSession recovery page is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let cursor = after_agent_session_id.map(str::to_owned);
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply_sender.send(list_starting_conversation_agent_sessions(
                        connection,
                        &workspace,
                        cursor.as_deref(),
                        limit,
                    ));
                }),
            },
            reply_receiver,
        )
    }

    fn activate_conversation_agent_session(
        &self,
        mut activation: ActivateConversationAgentSession,
    ) -> Result<CommittedConversationActivation, StoreError> {
        activation.occurred_at = canonicalize_utc_timestamp(&activation.occurred_at)?;
        if let Some(Value::String(reported_at)) =
            activation.session_event.payload.get_mut("reported_at")
        {
            *reported_at = canonicalize_utc_timestamp(reported_at)?;
        }
        if activation.principal_id.trim().is_empty()
            || activation.workspace_id.trim().is_empty()
            || activation.agent_session_id.trim().is_empty()
            || activation.host_instance_id.trim().is_empty()
            || activation.expected_session_version == 0
            || activation.expected_turn_version == 0
            || activation
                .native_session_ref
                .as_ref()
                .is_some_and(|handle| {
                    handle.is_empty() || handle.len() > 4096 || handle.chars().any(char::is_control)
                })
        {
            return Err(StoreError::Invalid(
                "Conversation session activation identity is invalid".to_owned(),
            ));
        }

        let mut session = self
            .get_agent_session(&activation.workspace_id, &activation.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if session.scope_kind != "CONVERSATION"
            || session.status != "STARTING"
            || session.version != activation.expected_session_version
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_session_version),
                actual: Some(session.version),
            });
        }
        let conversation_id = session.conversation_id.clone().ok_or_else(|| {
            StoreError::Integrity("Conversation session has no Conversation".to_owned())
        })?;
        let turn_id = session
            .conversation_turn_id
            .clone()
            .ok_or_else(|| StoreError::Integrity("Conversation session has no turn".to_owned()))?;

        let workspace_id = activation.workspace_id.clone();
        let conversation_for_read = conversation_id.clone();
        let turn_for_read = turn_id.clone();
        let (read_sender, read_receiver) = mpsc::channel();
        let mut turn = self
            .execute_command(
                Command::Operation {
                    operation: Box::new(move |connection| {
                        let _ = read_sender.send(conversations::load_turn(
                            connection,
                            &workspace_id,
                            &conversation_for_read,
                            &turn_for_read,
                        ));
                    }),
                },
                read_receiver,
            )?
            .ok_or(StoreError::NotFound)?;
        if turn.version != activation.expected_turn_version
            || turn.status != storage_core::conversation::ConversationTurnStatus::Open
            || turn.agent_session_id.is_some()
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_turn_version),
                actual: Some(turn.version),
            });
        }
        let turn_version = activation
            .expected_turn_version
            .checked_add(1)
            .filter(|version| *version <= i64::MAX as u64)
            .ok_or_else(|| StoreError::Invalid("ConversationTurn version exhausted".to_owned()))?;
        let session_version = activation
            .expected_session_version
            .checked_add(1)
            .filter(|version| *version <= i64::MAX as u64)
            .ok_or_else(|| StoreError::Invalid("AgentSession version exhausted".to_owned()))?;

        session.status = "ACTIVE".to_owned();
        session.last_event_at = Some(activation.occurred_at.clone());
        session.version = session_version;
        turn.status = storage_core::conversation::ConversationTurnStatus::Running;
        turn.agent_session_id = Some(session.agent_session_id.clone());
        turn.version = turn_version;

        if activation.session_event.workspace_id != session.workspace_id
            || activation.session_event.entity_type != "AgentSession"
            || activation.session_event.entity_id != session.agent_session_id
            || activation.session_event.event_type != "agent.session.started.v1"
            || activation.session_event.schema_version != 1
            || activation.session_event.entity_revision != session.version
            || activation.session_event.payload
                != json!({
                    "agent_session_id":session.agent_session_id,
                    "task_spec_revision":null,
                    "scope":{
                        "kind":"CONVERSATION",
                        "conversation_id":conversation_id,
                        "conversation_turn_id":turn_id
                    },
                    "agent_binding_id":session.agent_binding_id,
                    "endpoint_id":session.endpoint_id,
                    "runtime_id":session.runtime_id,
                    "runtime_incarnation_id":session.runtime_incarnation_id,
                    "session_state":"ACTIVE",
                    "reported_at":activation.occurred_at
                })
            || activation.turn_event.workspace_id != activation.workspace_id
            || activation.turn_event.entity_type != "ConversationTurn"
            || activation.turn_event.entity_id != turn.turn_id
            || activation.turn_event.event_type != "conversation.turn.status.changed.v1"
            || activation.turn_event.schema_version != 1
            || activation.turn_event.entity_revision != turn.version
            || activation.turn_event.payload
                != json!({
                    "turn_id":turn.turn_id,
                    "from":"OPEN",
                    "to":"RUNNING",
                    "reason_code":"SESSION_READY",
                    "agent_session_id":session.agent_session_id,
                    "aggregate_version":turn.version
                })
        {
            return Err(StoreError::Invalid(
                "Conversation session readiness events are inconsistent".to_owned(),
            ));
        }

        let session_bytes = canonical_json(&session)?;
        let blobs = Arc::clone(&self.inner.blobs);
        let session_blob = blobs.put(
            &session.workspace_id,
            BlobPurpose::AggregateState,
            &session_bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if session_blob.size_bytes != session_bytes.len() as u64
            || blobs.get(
                &session.workspace_id,
                BlobPurpose::AggregateState,
                &session_blob,
            )? != session_bytes
        {
            return Err(StoreError::Integrity(
                "active AgentSession aggregate state failed blob verification".to_owned(),
            ));
        }
        let session_state_ref = AggregateStateRef {
            blob: session_blob,
            entity_revision: session.version,
            record_schema_version: 1,
        };

        let turn_bytes = canonical_json(&turn)?;
        let turn_blob = blobs.put(
            &activation.workspace_id,
            BlobPurpose::AggregateState,
            &turn_bytes,
            STATE_MEDIA_TYPE,
        )?;
        if turn_blob.size_bytes != turn_bytes.len() as u64
            || blobs.get(
                &activation.workspace_id,
                BlobPurpose::AggregateState,
                &turn_blob,
            )? != turn_bytes
        {
            return Err(StoreError::Integrity(
                "running ConversationTurn aggregate state failed blob verification".to_owned(),
            ));
        }
        let turn_state_ref = AggregateStateRef {
            blob: turn_blob,
            entity_revision: turn.version,
            record_schema_version: 1,
        };

        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply_sender.send(activate_conversation_agent_session_transaction(
                        connection,
                        activation,
                        session,
                        turn,
                        session_state_ref,
                        turn_state_ref,
                    ));
                }),
            },
            reply_receiver,
        )
    }

    fn start_task_planning_session(
        &self,
        mut start: TaskPlanningSessionStart,
    ) -> Result<CommittedAgentSession, StoreError> {
        // Reject before canonicalization, BlobStore writes, idempotency receipts, or
        // AgentSession/event persistence so direct internal callers cannot bypass the
        // PlanningCoordinator preflight gate.
        let task_id = start.session.task_id.as_deref().unwrap_or("");
        require_task_planning_isolation_admission(
            start.isolation_admission.as_ref(),
            &start.session.workspace_id,
            task_id,
            &start.session.runtime_id,
            &start.session.runtime_incarnation_id,
        )?;
        start.session.started_at = canonicalize_utc_timestamp(&start.session.started_at)?;
        if start.session.version != 1
            || start.session.status != "STARTING"
            || start.session.scope_kind != "TASK_PLANNING"
            || start.session.conversation_id.is_some()
            || start.session.conversation_turn_id.is_some()
            || start.session.task_id.is_none()
            || start.session.task_spec_revision.is_none()
            || start.session.attempt_id.is_some()
            || start.expected_task_version == 0
        {
            return Err(StoreError::Invalid(
                "Task planning session start is invalid".to_owned(),
            ));
        }
        let bytes = canonical_json(&start.session)?;
        let blob = self.inner.blobs.put(
            &start.session.workspace_id,
            BlobPurpose::AggregateState,
            &bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if blob.size_bytes != bytes.len() as u64
            || self.inner.blobs.get(
                &start.session.workspace_id,
                BlobPurpose::AggregateState,
                &blob,
            )? != bytes
        {
            return Err(StoreError::Integrity(
                "AgentSession aggregate state failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: start.session.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::StartTaskPlanningSession {
                start,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn get_agent_session(
        &self,
        workspace_id: &str,
        agent_session_id: &str,
    ) -> Result<Option<AgentSessionRecord>, StoreError> {
        if workspace_id.trim().is_empty() || agent_session_id.trim().is_empty() {
            return Err(StoreError::Invalid(
                "AgentSession identity is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::GetAgentSession {
                workspace_id: workspace_id.to_owned(),
                agent_session_id: agent_session_id.to_owned(),
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn mark_starting_task_planning_session_lost(
        &self,
        mut transition: MarkStartingAgentSessionLost,
    ) -> Result<CommittedAgentSession, StoreError> {
        transition.occurred_at = canonicalize_utc_timestamp(&transition.occurred_at)?;
        let current = self
            .get_agent_session(&transition.workspace_id, &transition.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if current.scope_kind != "TASK_PLANNING"
            || current.status != "STARTING"
            || current.version != transition.expected_version
        {
            return Err(StoreError::Conflict {
                expected: Some(transition.expected_version),
                actual: Some(current.version),
            });
        }
        let next_version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        let mut next = current;
        next.status = "LOST".to_owned();
        next.last_event_at = Some(transition.occurred_at.clone());
        next.closed_at = Some(transition.occurred_at.clone());
        next.version = next_version;
        let task_id = next
            .task_id
            .as_deref()
            .ok_or_else(|| StoreError::Integrity("planning session Task is missing".to_owned()))?;
        let task_spec_revision = next.task_spec_revision.ok_or_else(|| {
            StoreError::Integrity("planning session TaskSpec is missing".to_owned())
        })?;
        if transition.event.workspace_id != next.workspace_id
            || transition.event.entity_type != "AgentSession"
            || transition.event.entity_id != next.agent_session_id
            || transition.event.event_type != "agent.session.lost.v1"
            || transition.event.entity_revision != next.version
            || transition.event.payload
                != json!({
                    "agent_session_id": next.agent_session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": next.agent_binding_id,
                    "endpoint_id": next.endpoint_id,
                    "runtime_id": next.runtime_id,
                    "runtime_incarnation_id": next.runtime_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "LOST",
                    "reported_at": transition.occurred_at,
                })
        {
            return Err(StoreError::Invalid(
                "AgentSession lost transition is inconsistent".to_owned(),
            ));
        }
        let bytes = canonical_json(&next)?;
        let blob = self.inner.blobs.put(
            &next.workspace_id,
            BlobPurpose::AggregateState,
            &bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if blob.size_bytes != bytes.len() as u64
            || self
                .inner
                .blobs
                .get(&next.workspace_id, BlobPurpose::AggregateState, &blob)?
                != bytes
        {
            return Err(StoreError::Integrity(
                "AgentSession lost state failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: next.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::MarkStartingAgentSessionLost {
                transition,
                next,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn settle_task_planning_session(
        &self,
        mut transition: storage_core::SettleTaskPlanningSession,
    ) -> Result<CommittedAgentSession, StoreError> {
        if !matches!(transition.outcome.as_str(), "CLOSED" | "LOST") {
            return Err(StoreError::Invalid(
                "planning session settle outcome must be CLOSED or LOST".to_owned(),
            ));
        }
        let expected_event_type = if transition.outcome == "CLOSED" {
            "agent.session.closed.v1"
        } else {
            "agent.session.lost.v1"
        };
        transition.occurred_at = canonicalize_utc_timestamp(&transition.occurred_at)?;
        let current = self
            .get_agent_session(&transition.workspace_id, &transition.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if current.scope_kind != "TASK_PLANNING"
            || current.status != "ACTIVE"
            || current.version != transition.expected_version
        {
            return Err(StoreError::Conflict {
                expected: Some(transition.expected_version),
                actual: Some(current.version),
            });
        }
        let next_version = current
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        let mut next = current;
        next.status = transition.outcome.clone();
        next.last_event_at = Some(transition.occurred_at.clone());
        next.closed_at = Some(transition.occurred_at.clone());
        next.version = next_version;
        let task_id = next
            .task_id
            .as_deref()
            .ok_or_else(|| StoreError::Integrity("planning session Task is missing".to_owned()))?;
        let task_spec_revision = next.task_spec_revision.ok_or_else(|| {
            StoreError::Integrity("planning session TaskSpec is missing".to_owned())
        })?;
        if transition.event.workspace_id != next.workspace_id
            || transition.event.entity_type != "AgentSession"
            || transition.event.entity_id != next.agent_session_id
            || transition.event.event_type != expected_event_type
            || transition.event.entity_revision != next.version
            || transition.event.payload
                != json!({
                    "agent_session_id": next.agent_session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": next.agent_binding_id,
                    "endpoint_id": next.endpoint_id,
                    "runtime_id": next.runtime_id,
                    "runtime_incarnation_id": next.runtime_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": transition.outcome,
                    "reported_at": transition.occurred_at,
                })
        {
            return Err(StoreError::Invalid(
                "AgentSession settle transition is inconsistent".to_owned(),
            ));
        }
        let bytes = canonical_json(&next)?;
        let blob = self.inner.blobs.put(
            &next.workspace_id,
            BlobPurpose::AggregateState,
            &bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if blob.size_bytes != bytes.len() as u64
            || self
                .inner
                .blobs
                .get(&next.workspace_id, BlobPurpose::AggregateState, &blob)?
                != bytes
        {
            return Err(StoreError::Integrity(
                "AgentSession settle state failed blob verification".to_owned(),
            ));
        }
        let state_ref = AggregateStateRef {
            blob,
            entity_revision: next.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::SettleTaskPlanningSession {
                transition,
                next,
                state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn activate_task_planning_session(
        &self,
        mut activation: ActivateTaskPlanningSession,
    ) -> Result<CommittedPlanningActivation, StoreError> {
        // Keep the storage boundary fail-closed as well as session reservation: a
        // direct caller cannot activate a planner or transition a READY Task to RUNNING
        // until Runtime-local isolation attestation is rechecked via admission proof.
        let proof = activation.isolation_admission.clone();
        let proof_task_id = proof
            .as_ref()
            .map(|value| value.task_id.as_str())
            .unwrap_or("");
        let proof_runtime_id = proof
            .as_ref()
            .map(|value| value.runtime_id.as_str())
            .unwrap_or("");
        let proof_runtime_incarnation_id = proof
            .as_ref()
            .map(|value| value.runtime_incarnation_id.as_str())
            .unwrap_or("");
        require_task_planning_isolation_admission(
            proof.as_ref(),
            &activation.workspace_id,
            proof_task_id,
            proof_runtime_id,
            proof_runtime_incarnation_id,
        )?;
        activation.occurred_at = canonicalize_utc_timestamp(&activation.occurred_at)?;
        if activation.expected_session_version == 0
            || activation.expected_task_version == 0
            || activation.workspace_id.trim().is_empty()
            || activation.agent_session_id.trim().is_empty()
            || activation.host_instance_id.trim().is_empty()
            || activation
                .native_session_ref
                .as_ref()
                .is_some_and(|handle| handle.len() > 4096 || handle.is_empty())
        {
            return Err(StoreError::Invalid(
                "planning session activation is invalid".to_owned(),
            ));
        }
        let mut session = self
            .get_agent_session(&activation.workspace_id, &activation.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        let task_id = session
            .task_id
            .as_deref()
            .ok_or_else(|| StoreError::Integrity("planning session Task is missing".to_owned()))?;
        // Recheck the Runtime proof against the durable session identity so a
        // mismatched Task/Runtime claim cannot activate the wrong planner.
        require_task_planning_isolation_admission(
            activation.isolation_admission.as_ref(),
            &session.workspace_id,
            task_id,
            &session.runtime_id,
            &session.runtime_incarnation_id,
        )?;
        if session.scope_kind != "TASK_PLANNING"
            || session.status != "STARTING"
            || session.version != activation.expected_session_version
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_session_version),
                actual: Some(session.version),
            });
        }
        let mut task = self
            .get_task(&activation.workspace_id, task_id)?
            .ok_or(StoreError::NotFound)?;
        if task.task.version != activation.expected_task_version
            || task.task.current_spec_revision != session.task_spec_revision.unwrap_or_default()
            || task.task.lead_agent_binding_id != session.agent_binding_id
            || !matches!(task.task.status.as_str(), "READY" | "RUNNING")
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_task_version),
                actual: Some(task.task.version),
            });
        }
        let task_needs_running_transition = task.task.status == "READY";
        if task_needs_running_transition {
            task.task.status = "RUNNING".to_owned();
            task.task.updated_at = activation.occurred_at.clone();
            task.task.version = task
                .task
                .version
                .checked_add(1)
                .ok_or_else(|| StoreError::Integrity("Task version exhausted".to_owned()))?;
        }
        session.status = "ACTIVE".to_owned();
        session.last_event_at = Some(activation.occurred_at.clone());
        session.version = session
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
            StoreError::Integrity("planning session TaskSpec is missing".to_owned())
        })?;
        if activation.session_event.workspace_id != session.workspace_id
            || activation.session_event.schema_version != 1
            || activation.session_event.entity_type != "AgentSession"
            || activation.session_event.entity_id != session.agent_session_id
            || activation.session_event.event_type != "agent.session.started.v1"
            || activation.session_event.entity_revision != session.version
            || activation.session_event.payload
                != json!({
                    "agent_session_id": session.agent_session_id,
                    "scope": {"kind":"TASK_PLANNING", "task_id":task_id},
                    "agent_binding_id": session.agent_binding_id,
                    "endpoint_id": session.endpoint_id,
                    "runtime_id": session.runtime_id,
                    "runtime_incarnation_id": session.runtime_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "ACTIVE",
                    "reported_at": activation.occurred_at,
                })
        {
            return Err(StoreError::Invalid(
                "planning session readiness event is inconsistent".to_owned(),
            ));
        }
        if task_needs_running_transition {
            let event = activation.task_status_event.as_ref().ok_or_else(|| {
                StoreError::Invalid("Task RUNNING transition event is required".to_owned())
            })?;
            if event.workspace_id != task.task.workspace_id
                || event.schema_version != 1
                || event.entity_type != "Task"
                || event.entity_id != task.task.task_id
                || event.event_type != "task.status.changed.v1"
                || event.entity_revision != task.task.version
                || event.payload
                    != json!({
                        "task_id": task.task.task_id,
                        "from": "READY",
                        "to": "RUNNING",
                        "reason_code": "LEAD_PLANNING_SESSION_READY",
                        "actor": {"service_id":"PlanningCoordinator"},
                        "aggregate_version": task.task.version,
                        "blocking_conditions": task.task.blocking_conditions,
                    })
            {
                return Err(StoreError::Invalid(
                    "Task RUNNING transition event is inconsistent".to_owned(),
                ));
            }
        } else if activation.task_status_event.is_some() {
            return Err(StoreError::Invalid(
                "unchanged Task must not append a status event".to_owned(),
            ));
        }

        let session_bytes = canonical_json(&session)?;
        let session_blob = self.inner.blobs.put(
            &session.workspace_id,
            BlobPurpose::AggregateState,
            &session_bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if session_blob.size_bytes != session_bytes.len() as u64
            || self.inner.blobs.get(
                &session.workspace_id,
                BlobPurpose::AggregateState,
                &session_blob,
            )? != session_bytes
        {
            return Err(StoreError::Integrity(
                "active AgentSession aggregate state failed blob verification".to_owned(),
            ));
        }
        let session_state_ref = AggregateStateRef {
            blob: session_blob,
            entity_revision: session.version,
            record_schema_version: 1,
        };
        let task_state_ref = if task_needs_running_transition {
            let snapshot = TaskAggregateSnapshot {
                task: task.task.clone(),
                current_spec_revision: task.current_spec_revision.clone(),
                current_plan_revision: None,
                current_steps: Vec::new(),
            };
            let task_bytes = canonical_json(&snapshot)?;
            let task_blob = self.inner.blobs.put(
                &task.task.workspace_id,
                BlobPurpose::AggregateState,
                &task_bytes,
                TASK_STATE_MEDIA_TYPE,
            )?;
            if task_blob.size_bytes != task_bytes.len() as u64
                || self.inner.blobs.get(
                    &task.task.workspace_id,
                    BlobPurpose::AggregateState,
                    &task_blob,
                )? != task_bytes
            {
                return Err(StoreError::Integrity(
                    "running Task aggregate state failed blob verification".to_owned(),
                ));
            }
            Some(AggregateStateRef {
                blob: task_blob,
                entity_revision: task.task.version,
                record_schema_version: 1,
            })
        } else {
            None
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ActivateTaskPlanningSession {
                activation,
                session,
                task,
                session_state_ref,
                task_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn list_starting_task_planning_sessions(
        &self,
        workspace_id: &str,
        limit: usize,
    ) -> Result<Vec<AgentSessionRecord>, StoreError> {
        if workspace_id.trim().is_empty() || !(1..=500).contains(&limit) {
            return Err(StoreError::Invalid(
                "AgentSession recovery query is invalid".to_owned(),
            ));
        }
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ListStartingTaskPlanningSessions {
                workspace_id: workspace_id.to_owned(),
                limit,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }

    fn activate_attempt_execution_session(
        &self,
        mut activation: ActivateAttemptExecutionSession,
    ) -> Result<CommittedAttemptExecutionActivation, StoreError> {
        activation.occurred_at = canonicalize_utc_timestamp(&activation.occurred_at)?;
        if activation.expected_session_version == 0
            || activation.expected_attempt_version == 0
            || activation.workspace_id.trim().is_empty()
            || activation.agent_session_id.trim().is_empty()
            || activation.host_instance_id.trim().is_empty()
            || activation
                .native_session_ref
                .as_ref()
                .is_some_and(|handle| handle.len() > 4096 || handle.is_empty())
        {
            return Err(StoreError::Invalid(
                "Attempt-execution session activation is invalid".to_owned(),
            ));
        }
        let mut session = self
            .get_agent_session(&activation.workspace_id, &activation.agent_session_id)?
            .ok_or(StoreError::NotFound)?;
        if session.scope_kind != "ATTEMPT_EXECUTION"
            || session.status != "STARTING"
            || session.version != activation.expected_session_version
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_session_version),
                actual: Some(session.version),
            });
        }
        let task_id = session
            .task_id
            .clone()
            .ok_or_else(|| StoreError::Integrity("Attempt session Task is missing".to_owned()))?;
        let attempt_id = session.attempt_id.clone().ok_or_else(|| {
            StoreError::Integrity("Attempt session Attempt is missing".to_owned())
        })?;
        let task_spec_revision = session.task_spec_revision.ok_or_else(|| {
            StoreError::Integrity("Attempt session TaskSpec is missing".to_owned())
        })?;
        if session.endpoint_id.trim().is_empty() {
            return Err(StoreError::Integrity(
                "Attempt session endpoint is missing".to_owned(),
            ));
        }
        let task_for_read = task_id.clone();
        let attempt_for_read = attempt_id.clone();
        let (read_sender, read_receiver) = mpsc::channel();
        let mut attempt = self
            .execute_command(
                Command::Operation {
                    operation: Box::new(move |connection| {
                        let _ = read_sender.send(execution::load_attempt(
                            connection,
                            &task_for_read,
                            &attempt_for_read,
                        ));
                    }),
                },
                read_receiver,
            )?
            .ok_or(StoreError::NotFound)?;
        if attempt.version != activation.expected_attempt_version
            || attempt.status != storage_core::AttemptState::Preparing
            || attempt.agent_session_id.as_deref() != Some(session.agent_session_id.as_str())
            || attempt.agent_binding_id != session.agent_binding_id
            || attempt.runtime_id != session.runtime_id
            || attempt.runtime_incarnation_id != session.runtime_incarnation_id
            || attempt.task_id != task_id
        {
            return Err(StoreError::Conflict {
                expected: Some(activation.expected_attempt_version),
                actual: Some(attempt.version),
            });
        }

        session.status = "ACTIVE".to_owned();
        session.last_event_at = Some(activation.occurred_at.clone());
        session.version = session
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("AgentSession version exhausted".to_owned()))?;
        attempt.status = storage_core::AttemptState::Running;
        attempt.version = attempt
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Attempt version exhausted".to_owned()))?;

        if activation.session_event.workspace_id != session.workspace_id
            || activation.session_event.schema_version != 1
            || activation.session_event.entity_type != "AgentSession"
            || activation.session_event.entity_id != session.agent_session_id
            || activation.session_event.event_type != "agent.session.started.v1"
            || activation.session_event.entity_revision != session.version
            || activation.session_event.payload
                != json!({
                    "agent_session_id": session.agent_session_id,
                    "scope": {
                        "kind": "ATTEMPT_EXECUTION",
                        "task_id": task_id,
                        "attempt_id": attempt_id,
                    },
                    "environment_id": attempt.environment_id,
                    "agent_binding_id": session.agent_binding_id,
                    "endpoint_id": session.endpoint_id,
                    "runtime_id": session.runtime_id,
                    "runtime_incarnation_id": session.runtime_incarnation_id,
                    "task_spec_revision": task_spec_revision,
                    "session_state": "ACTIVE",
                    "reported_at": activation.occurred_at,
                })
        {
            return Err(StoreError::Invalid(
                "Attempt-execution session readiness event is inconsistent".to_owned(),
            ));
        }
        if activation.attempt_status_event.workspace_id != activation.workspace_id
            || activation.attempt_status_event.schema_version != 1
            || activation.attempt_status_event.entity_type != "Attempt"
            || activation.attempt_status_event.entity_id != attempt_id
            || activation.attempt_status_event.event_type != "attempt.status.changed.v1"
            || activation.attempt_status_event.entity_revision != attempt.version
            || activation.attempt_status_event.payload
                != json!({
                    "attempt_id": attempt_id,
                    "from": "PREPARING",
                    "to": "RUNNING",
                    "reason_code": "SESSION_READY",
                    "aggregate_version": attempt.version,
                })
        {
            return Err(StoreError::Invalid(
                "Attempt RUNNING transition event is inconsistent".to_owned(),
            ));
        }

        let session_bytes = canonical_json(&session)?;
        let session_blob = self.inner.blobs.put(
            &session.workspace_id,
            BlobPurpose::AggregateState,
            &session_bytes,
            "application/vnd.litecowork.agent-session+json",
        )?;
        if session_blob.size_bytes != session_bytes.len() as u64
            || self.inner.blobs.get(
                &session.workspace_id,
                BlobPurpose::AggregateState,
                &session_blob,
            )? != session_bytes
        {
            return Err(StoreError::Integrity(
                "active AgentSession aggregate state failed blob verification".to_owned(),
            ));
        }
        let session_state_ref = AggregateStateRef {
            blob: session_blob,
            entity_revision: session.version,
            record_schema_version: 1,
        };
        let attempt_bytes = canonical_json(&attempt)?;
        let attempt_blob = self.inner.blobs.put(
            &activation.workspace_id,
            BlobPurpose::AggregateState,
            &attempt_bytes,
            "application/vnd.litecowork.attempt+json",
        )?;
        if attempt_blob.size_bytes != attempt_bytes.len() as u64
            || self.inner.blobs.get(
                &activation.workspace_id,
                BlobPurpose::AggregateState,
                &attempt_blob,
            )? != attempt_bytes
        {
            return Err(StoreError::Integrity(
                "running Attempt aggregate state failed blob verification".to_owned(),
            ));
        }
        let attempt_state_ref = AggregateStateRef {
            blob: attempt_blob,
            entity_revision: attempt.version,
            record_schema_version: 1,
        };
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.execute_command(
            Command::ActivateAttemptExecutionSession {
                activation,
                session,
                attempt,
                session_state_ref,
                attempt_state_ref,
                reply: reply_sender,
            },
            reply_receiver,
        )
    }
}
