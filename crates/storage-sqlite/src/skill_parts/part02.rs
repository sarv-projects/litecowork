impl SqliteSkillStore {
    /// Create one demonstration capture session.
    pub fn create_demonstration_session(
        &self,
        request: DemonstrationCreateRequest,
    ) -> Result<CommittedDemonstrationSession, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let session = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedDemonstrationSession>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                if current_aggregate_revision(
                    &tx,
                    &request.workspace_id,
                    DEMONSTRATION_ENTITY,
                    &request.session.session_id,
                )?
                .is_some()
                {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let mut session = request.session.clone();
                session.workspace_id = request.workspace_id.clone();
                session.version = 1;
                session.validate().map_err(skill_guard_error)?;
                tx.commit().map_err(map_database_error)?;
                session
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                1,
                &session,
                DEMONSTRATION_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedDemonstrationSession>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                None,
            )?;
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &request.workspace_id,
                    DEMONSTRATION_ENTITY,
                    &session.session_id,
                    1,
                    "demonstration.started.v1",
                    json!({
                        "demonstration_session_id": session.session_id,
                        "workspace_id": request.workspace_id,
                        "environment_id": session.environment_id,
                        "status": session.status,
                        "aggregate_version": 1,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "DEMONSTRATION_STARTED",
                &json!({"demonstration_session_id": session.session_id}),
                &context,
                &json!({"demonstration_session_id": session.session_id}),
            )?;
            let committed = CommittedDemonstrationSession {
                session,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Read one demonstration capture session.
    pub fn get_demonstration_session(
        &self,
        principal_id: &str,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Option<DemonstrationSessionRecord>, StoreError> {
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        let id = session_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            load_aggregate::<DemonstrationSessionRecord>(
                &tx,
                &store,
                &workspace,
                DEMONSTRATION_ENTITY,
                &id,
            )
        })
    }
    /// List the bounded demonstration sessions of one Workspace.
    pub fn list_demonstration_sessions(
        &self,
        principal_id: &str,
        workspace_id: &str,
        after: Option<(String, String)>,
        limit: usize,
    ) -> Result<DemonstrationSessionPage, StoreError> {
        if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
            return Err(StoreError::Invalid(
                "Demonstration page limit is invalid".to_owned(),
            ));
        }
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            let page = list_aggregate::<DemonstrationSessionRecord>(
                &tx,
                &store,
                &workspace,
                DEMONSTRATION_ENTITY,
                after,
                limit,
            )?;
            Ok(DemonstrationSessionPage {
                items: page.items,
                next: page.next,
            })
        })
    }
    /// Apply one owner-controlled lifecycle change to a capture session.
    pub fn transition_demonstration_session(
        &self,
        request: DemonstrationTransitionRequest,
    ) -> Result<CommittedDemonstrationSession, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let session = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedDemonstrationSession>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                let current = load_aggregate::<DemonstrationSessionRecord>(
                    &tx,
                    &store,
                    &request.workspace_id,
                    DEMONSTRATION_ENTITY,
                    &request.session_id,
                )?
                .ok_or(StoreError::NotFound)?;
                if current.version != request.expected_version {
                    return Err(StoreError::Conflict {
                        expected: Some(request.expected_version),
                        actual: Some(current.version),
                    });
                }
                let mut session = current.clone();
                match request.transition {
                    DemonstrationTransition::Pause => {
                        if session.status != DemonstrationStatus::Capturing {
                            return Err(StoreError::Invalid(
                                "Only a capturing demonstration can be paused".to_owned(),
                            ));
                        }
                        session.status = DemonstrationStatus::Paused;
                    }
                    DemonstrationTransition::Resume => {
                        if session.status != DemonstrationStatus::Paused {
                            return Err(StoreError::Invalid(
                                "Only a paused demonstration can be resumed".to_owned(),
                            ));
                        }
                        session.status = DemonstrationStatus::Capturing;
                    }
                    DemonstrationTransition::Abort => {
                        if session.status.is_terminal() {
                            return Err(StoreError::Invalid(
                                "A finished demonstration cannot be aborted".to_owned(),
                            ));
                        }
                        session.status = DemonstrationStatus::Aborted;
                        session.completed_at = Some(context.recorded_at.clone());
                    }
                }
                session.updated_at = context.recorded_at.clone();
                session.version = current.version + 1;
                tx.commit().map_err(map_database_error)?;
                session
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                session.version,
                &session,
                DEMONSTRATION_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedDemonstrationSession>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                Some(request.expected_version),
            )?;
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &request.workspace_id,
                    DEMONSTRATION_ENTITY,
                    &session.session_id,
                    session.version,
                    "demonstration.transitioned.v1",
                    json!({
                        "demonstration_session_id": session.session_id,
                        "workspace_id": request.workspace_id,
                        "transition": request.transition.as_str(),
                        "status": session.status,
                        "captured_action_count": session.captured_action_count,
                        "captured_trace_bytes": session.captured_trace_bytes,
                        "aggregate_version": session.version,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "DEMONSTRATION_TRANSITIONED",
                &json!({"demonstration_session_id": session.session_id}),
                &context,
                &json!({
                    "demonstration_session_id": session.session_id,
                    "transition": request.transition.as_str(),
                    "status": session.status,
                }),
            )?;
            let committed = CommittedDemonstrationSession {
                session,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Append one observed action to a capture session.
    ///
    /// The session's consent, Environment, status, and caps are all re-checked
    /// under Immediate before any durable mutation. A sensitive region under the
    /// `PAUSE_ON_DETECTION` policy pauses the session durably after the blob put,
    /// so a later observation cannot slip past the pause.
    pub fn append_demonstration_action(
        &self,
        request: DemonstrationAppendRequest,
    ) -> Result<DemonstrationAppendOutcome, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            enum AppendPlan {
                Record {
                    session: DemonstrationSessionRecord,
                    prior_version: u64,
                    sensitive_fields_omitted: bool,
                    sequence: u32,
                    kind: String,
                },
                PauseOnSensitive {
                    session: DemonstrationSessionRecord,
                    prior_version: u64,
                    reason: String,
                },
            }
            // Probe under Immediate; BlobStore put stays outside the lock.
            let plan = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                let current = load_aggregate::<DemonstrationSessionRecord>(
                    &tx,
                    &store,
                    &request.workspace_id,
                    DEMONSTRATION_ENTITY,
                    &request.session_id,
                )?
                .ok_or(StoreError::NotFound)?;
                let elapsed_ms = elapsed_millis(&current.started_at, &request.now);
                let decision = storage_core::evaluate_capture_append(
                    &current.capture_policy,
                    current.status,
                    &request.environment_id,
                    &current.environment_id,
                    current.captured_action_count,
                    current.captured_trace_bytes,
                    elapsed_ms,
                    &request.action,
                );
                let plan = match decision {
                    storage_core::CaptureDecision::Recorded {
                        action_count,
                        trace_bytes,
                    } => {
                        let mut session = current.clone();
                        session.actions.push(request.action.clone());
                        session.captured_action_count = action_count;
                        session.captured_trace_bytes = trace_bytes;
                        session.updated_at = context.recorded_at.clone();
                        session.version = current.version + 1;
                        AppendPlan::Record {
                            prior_version: current.version,
                            sequence: request.action.sequence,
                            kind: request.action.kind.clone(),
                            session,
                            sensitive_fields_omitted: false,
                        }
                    }
                    storage_core::CaptureDecision::RecordedWithSensitiveFieldsOmitted {
                        action_count,
                        trace_bytes,
                    } => {
                        // The semantic step is kept; the observed value and the
                        // pointer hint never reach durable state.
                        let mut session = current.clone();
                        session
                            .actions
                            .push(request.action.without_sensitive_fields());
                        session.captured_action_count = action_count;
                        session.captured_trace_bytes = trace_bytes;
                        session.updated_at = context.recorded_at.clone();
                        session.version = current.version + 1;
                        AppendPlan::Record {
                            prior_version: current.version,
                            sequence: request.action.sequence,
                            kind: request.action.kind.clone(),
                            session,
                            sensitive_fields_omitted: true,
                        }
                    }
                    storage_core::CaptureDecision::Refused { reason } => {
                        if reason == storage_core::CaptureRefusal::SensitiveRegionPaused {
                            // The capture stops here and stays stopped until an
                            // explicit owner resume.
                            let mut session = current.clone();
                            session.status = DemonstrationStatus::Paused;
                            session.updated_at = context.recorded_at.clone();
                            session.version = current.version + 1;
                            AppendPlan::PauseOnSensitive {
                                prior_version: current.version,
                                session,
                                reason: format!("{reason:?}"),
                            }
                        } else {
                            tx.commit().map_err(map_database_error)?;
                            return Ok(DemonstrationAppendOutcome::Refused {
                                reason: format!("{reason:?}"),
                            });
                        }
                    }
                };
                tx.commit().map_err(map_database_error)?;
                plan
            };
            match plan {
                AppendPlan::Record {
                    session,
                    prior_version,
                    sensitive_fields_omitted,
                    sequence,
                    kind,
                } => {
                    let state_ref = put_skill_aggregate_state(
                        &store,
                        &request.workspace_id,
                        session.version,
                        &session,
                        DEMONSTRATION_MEDIA_TYPE,
                    )?;
                    let tx = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(map_database_error)?;
                    require_aggregate_revision(
                        &tx,
                        &request.workspace_id,
                        DEMONSTRATION_ENTITY,
                        &session.session_id,
                        Some(prior_version),
                    )?;
                    insert_skill_aggregate_snapshot(
                        &tx,
                        &request.workspace_id,
                        DEMONSTRATION_ENTITY,
                        &session.session_id,
                        &state_ref,
                        &context.recorded_at,
                    )?;
                    let mut payload = json!({
                        "demonstration_session_id": session.session_id,
                        "workspace_id": request.workspace_id,
                        "sequence": sequence,
                        "kind": kind,
                        "captured_action_count": session.captured_action_count,
                        "captured_trace_bytes": session.captured_trace_bytes,
                        "aggregate_version": session.version,
                    });
                    if sensitive_fields_omitted {
                        payload["sensitive_fields_omitted"] = json!(true);
                    }
                    let _event = insert_domain_event(
                        &tx,
                        &event_draft(
                            &context,
                            &request.workspace_id,
                            DEMONSTRATION_ENTITY,
                            &session.session_id,
                            session.version,
                            "demonstration.action.captured.v1",
                            payload,
                        )?,
                        &state_ref,
                    )?;
                    tx.commit().map_err(map_database_error)?;
                    Ok(DemonstrationAppendOutcome::Recorded { session })
                }
                AppendPlan::PauseOnSensitive {
                    session,
                    prior_version,
                    reason,
                } => {
                    let state_ref = put_skill_aggregate_state(
                        &store,
                        &request.workspace_id,
                        session.version,
                        &session,
                        DEMONSTRATION_MEDIA_TYPE,
                    )?;
                    let tx = connection
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .map_err(map_database_error)?;
                    require_aggregate_revision(
                        &tx,
                        &request.workspace_id,
                        DEMONSTRATION_ENTITY,
                        &session.session_id,
                        Some(prior_version),
                    )?;
                    insert_skill_aggregate_snapshot(
                        &tx,
                        &request.workspace_id,
                        DEMONSTRATION_ENTITY,
                        &session.session_id,
                        &state_ref,
                        &context.recorded_at,
                    )?;
                    let _event = insert_domain_event(
                        &tx,
                        &event_draft(
                            &context,
                            &request.workspace_id,
                            DEMONSTRATION_ENTITY,
                            &session.session_id,
                            session.version,
                            "demonstration.transitioned.v1",
                            json!({
                                "demonstration_session_id": session.session_id,
                                "workspace_id": request.workspace_id,
                                "transition": "PAUSE",
                                "reason_code": "SENSITIVE_REGION_DETECTED",
                                "status": session.status,
                                "captured_action_count": session.captured_action_count,
                                "captured_trace_bytes": session.captured_trace_bytes,
                                "aggregate_version": session.version,
                            }),
                        )?,
                        &state_ref,
                    )?;
                    write_audit(
                        &tx,
                        &request.workspace_id,
                        &context.origin_runtime_id,
                        "DEMONSTRATION_PAUSED_ON_SENSITIVE_REGION",
                        &json!({"demonstration_session_id": session.session_id}),
                        &context,
                        &json!({
                            "demonstration_session_id": session.session_id,
                            "reason_code": "SENSITIVE_REGION_DETECTED",
                        }),
                    )?;
                    tx.commit().map_err(map_database_error)?;
                    Ok(DemonstrationAppendOutcome::Refused { reason })
                }
            }
        })
    }
    /// Mark one capture session as converted into a SkillProposal.
    pub fn complete_demonstration_session(
        &self,
        principal_id: &str,
        workspace_id: &str,
        session_id: &str,
        expected_version: u64,
        trace_resource_id: Option<String>,
        skill_proposal_id: Option<String>,
    ) -> Result<CommittedDemonstrationSession, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        let id = session_id.to_owned();
        self.run(move |connection| {
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let session = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &workspace, &principal)?;
                let current = load_aggregate::<DemonstrationSessionRecord>(
                    &tx,
                    &store,
                    &workspace,
                    DEMONSTRATION_ENTITY,
                    &id,
                )?
                .ok_or(StoreError::NotFound)?;
                if current.version != expected_version {
                    return Err(StoreError::Conflict {
                        expected: Some(expected_version),
                        actual: Some(current.version),
                    });
                }
                if current.status.is_terminal() {
                    return Err(StoreError::Invalid(
                        "A finished demonstration cannot be completed again".to_owned(),
                    ));
                }
                let mut session = current.clone();
                session.status = DemonstrationStatus::Converted;
                session.completed_at = Some(context.recorded_at.clone());
                session.updated_at = context.recorded_at.clone();
                session.trace_resource_id = trace_resource_id;
                session.skill_proposal_id = skill_proposal_id;
                session.version = current.version + 1;
                tx.commit().map_err(map_database_error)?;
                session
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &workspace,
                session.version,
                &session,
                DEMONSTRATION_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            require_aggregate_revision(
                &tx,
                &workspace,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                Some(expected_version),
            )?;
            insert_skill_aggregate_snapshot(
                &tx,
                &workspace,
                DEMONSTRATION_ENTITY,
                &session.session_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &workspace,
                    DEMONSTRATION_ENTITY,
                    &session.session_id,
                    session.version,
                    "demonstration.converted.v1",
                    json!({
                        "demonstration_session_id": session.session_id,
                        "workspace_id": workspace,
                        "status": session.status,
                        "trace_resource_id": session.trace_resource_id,
                        "skill_proposal_id": session.skill_proposal_id,
                        "aggregate_version": session.version,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &workspace,
                &principal,
                "DEMONSTRATION_CONVERTED",
                &json!({"demonstration_session_id": session.session_id}),
                &context,
                &json!({
                    "demonstration_session_id": session.session_id,
                    "skill_proposal_id": session.skill_proposal_id,
                }),
            )?;
            let committed = CommittedDemonstrationSession {
                session,
                event,
                replayed: false,
            };
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Commit one host-issued MCP App frame.
    ///
    /// The frame descriptor and its host-issued nonce are written in the same
    /// Immediate write transaction as the canonical event and the replay receipt,
    /// after the aggregate blob is put outside that lock. The nonce is never
    /// written into the event payload: a frame's nonce is host-local session
    /// material, not a replicated fact.
    pub fn put_app_frame(
        &self,
        request: AppFrameCreateRequest,
    ) -> Result<CommittedAppFrame, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let frame = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedAppFrame>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                if current_aggregate_revision(
                    &tx,
                    &request.workspace_id,
                    APP_FRAME_ENTITY,
                    &request.frame.frame_id,
                )?
                .is_some()
                {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let mut frame = request.frame.clone();
                frame.workspace_id = request.workspace_id.clone();
                frame.version = 1;
                frame.validate().map_err(skill_guard_error)?;
                tx.commit().map_err(map_database_error)?;
                frame
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                1,
                &frame,
                APP_FRAME_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedAppFrame>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                APP_FRAME_ENTITY,
                &frame.frame_id,
                None,
            )?;
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                APP_FRAME_ENTITY,
                &frame.frame_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &request.workspace_id,
                    APP_FRAME_ENTITY,
                    &frame.frame_id,
                    1,
                    "mcp_app.frame.issued.v1",
                    json!({
                        "frame_id": frame.frame_id,
                        "workspace_id": request.workspace_id,
                        "server_identity": frame.descriptor.server_identity,
                        "resource_uri": frame.descriptor.resource_uri,
                        "content_digest": frame.descriptor.content_digest,
                        "origin": frame.descriptor.origin,
                        "expires_at": frame.descriptor.expires_at,
                        "aggregate_version": 1,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "MCP_APP_FRAME_ISSUED",
                &json!({"frame_id": frame.frame_id}),
                &context,
                &json!({"frame_id": frame.frame_id}),
            )?;
            let committed = CommittedAppFrame {
                frame,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Read one host-issued MCP App frame.
    ///
    /// The read is owner-scoped: a frame belongs to the Workspace that issued
    /// it and is never visible from another Workspace.
    pub fn get_app_frame(
        &self,
        principal_id: &str,
        workspace_id: &str,
        frame_id: &str,
    ) -> Result<Option<McpAppFrameRecord>, StoreError> {
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        let id = frame_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            load_aggregate::<McpAppFrameRecord>(&tx, &store, &workspace, APP_FRAME_ENTITY, &id)
        })
    }
}
