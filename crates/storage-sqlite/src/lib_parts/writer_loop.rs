fn writer_loop(
    path: PathBuf,
    config: SqliteConfig,
    blobs: Arc<dyn BlobStore>,
    receiver: Receiver<Command>,
    ready: SyncSender<Result<(), StoreError>>,
) {
    let connection = open_and_migrate(&path, &config);
    match connection {
        Ok(mut connection) => {
            if ready.send(Ok(())).is_err() {
                return;
            }
            while let Ok(command) = receiver.recv() {
                match command {
                    Command::Operation { operation } => operation(&mut connection),
                    Command::ProcessNextWorkspaceRootCleanupBatch {
                        origin_runtime_id,
                        now,
                        reply,
                    } => {
                        let result = (|| {
                            let transaction = connection
                                .transaction_with_behavior(TransactionBehavior::Immediate)
                                .map_err(map_database_error)?;
                            let processed = workspace_root_cleanup::process_next_pending_batch(
                                &transaction,
                                &origin_runtime_id,
                                &now,
                            )?;
                            transaction.commit().map_err(map_database_error)?;
                            Ok(processed)
                        })();
                        let _ = reply.send(result);
                    }
                    Command::AuthorizeArtifactAppend {
                        workspace_id,
                        artifact_id,
                        principal_id,
                        expected_artifact_version,
                        expected_content_version,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::authorize_artifact_append(
                            &connection,
                            &workspace_id,
                            &artifact_id,
                            &principal_id,
                            expected_artifact_version,
                            expected_content_version,
                        ));
                    }
                    Command::GetArtifactAppendHeads {
                        workspace_id,
                        artifact_id,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::get_artifact_append_heads(
                            &connection,
                            &workspace_id,
                            &artifact_id,
                        ));
                    }
                    Command::ResolveArtifactAppendReplay {
                        workspace_id,
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::resolve_artifact_append_replay(
                            &connection,
                            &workspace_id,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        ));
                    }
                    Command::GetArtifact {
                        workspace_id,
                        artifact_id,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::get_artifact(
                            &connection,
                            &workspace_id,
                            &artifact_id,
                        ));
                    }
                    Command::ListArtifacts {
                        workspace_id,
                        library_status,
                        task_id,
                        after_created_at,
                        after_artifact_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::list_artifacts(
                            &connection,
                            &workspace_id,
                            library_status.as_deref(),
                            task_id.as_deref(),
                            after_created_at.as_deref(),
                            after_artifact_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::ListDependencyInvalidations { request, reply } => {
                        let _ = reply.send(artifacts::list_dependency_invalidations(
                            &connection,
                            &request,
                        ));
                    }
                    Command::ListResourceDependents { request, reply } => {
                        let _ = reply.send(dependencies::list_resource_dependents(
                            &connection,
                            &request,
                        ));
                    }
                    Command::GetArtifactVersion {
                        workspace_id,
                        artifact_id,
                        version,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::get_artifact_version(
                            &connection,
                            &workspace_id,
                            &artifact_id,
                            version,
                        ));
                    }
                    Command::GetTaskPresentation {
                        workspace_id,
                        task_id,
                        origin_runtime_id,
                        reply,
                    } => {
                        let _ = reply.send(artifacts::read_task_presentation(
                            &mut connection,
                            &workspace_id,
                            &task_id,
                            &origin_runtime_id,
                        ));
                    }
                    Command::EnrollLocalRuntimeInWorkspace {
                        request,
                        request_digest,
                        binding,
                        reply,
                    } => {
                        let _ = reply.send(enroll_local_runtime_transaction(
                            &mut connection,
                            request,
                            request_digest,
                            binding,
                        ));
                    }
                    Command::GetCurrentLocalRuntimeWorkspaceBinding { lookup, reply } => {
                        let _ = reply.send(get_current_local_runtime_workspace_binding(
                            &connection,
                            &lookup,
                        ));
                    }
                    Command::ListWorkspaceRuntimeBindings { request, reply } => {
                        let _ =
                            reply.send(list_workspace_runtime_bindings_page(&connection, &request));
                    }
                    Command::PutAgentProfile {
                        profile,
                        endpoints,
                        reply,
                    } => {
                        let _ = reply.send(put_agent_profile_transaction(
                            &mut connection,
                            profile,
                            endpoints,
                        ));
                    }
                    Command::RegisterLocalAgentEndpointBinding { binding, reply } => {
                        let _ = reply.send(register_local_endpoint_binding_transaction(
                            &mut connection,
                            binding,
                        ));
                    }
                    Command::GetLocalAgentEndpointBinding {
                        runtime_id,
                        runtime_incarnation_id,
                        endpoint_id,
                        now,
                        reply,
                    } => {
                        let _ = reply.send(get_local_endpoint_binding(
                            &connection,
                            &runtime_id,
                            &runtime_incarnation_id,
                            &endpoint_id,
                            &now,
                        ));
                    }
                    Command::PublishRuntimeOffer { offer, reply } => {
                        let _ =
                            reply.send(publish_runtime_offer_transaction(&mut connection, offer));
                    }
                    Command::ListRuntimeOffers { request, reply } => {
                        let _ =
                            reply.send(list_runtime_offers_transaction(&mut connection, request));
                    }
                    Command::ListRuntimeCapabilityHosts { request, reply } => {
                        let _ = reply.send(list_runtime_capability_hosts_transaction(
                            &mut connection,
                            request,
                        ));
                    }
                    Command::ListAgentProfiles {
                        owner_principal_id,
                        workspace_id,
                        now,
                        reply,
                    } => {
                        let _ = reply.send(list_agent_profiles(
                            &connection,
                            &owner_principal_id,
                            &workspace_id,
                            &now,
                        ));
                    }
                    Command::CreateAgentBinding { request, reply } => {
                        let _ = reply.send(create_agent_binding_transaction(
                            &mut connection,
                            blobs.as_ref(),
                            request,
                        ));
                    }
                    Command::GetAgentBinding {
                        owner_principal_id,
                        workspace_id,
                        agent_binding_id,
                        reply,
                    } => {
                        let _ = reply.send(get_agent_binding(
                            &connection,
                            &owner_principal_id,
                            &workspace_id,
                            &agent_binding_id,
                        ));
                    }
                    Command::ListAgentBindings {
                        owner_principal_id,
                        workspace_id,
                        reply,
                    } => {
                        let _ = reply.send(list_agent_bindings(
                            &connection,
                            &owner_principal_id,
                            &workspace_id,
                        ));
                    }
                    Command::EnableAgentBinding { request, reply } => {
                        let _ = reply.send(enable_agent_binding_transaction(
                            &mut connection,
                            blobs.as_ref(),
                            request,
                        ));
                    }
                    Command::DisableAgentBinding { request, reply } => {
                        let _ = reply.send(disable_agent_binding_transaction(
                            &mut connection,
                            blobs.as_ref(),
                            request,
                        ));
                    }
                    Command::GetAgentBindingReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ = reply.send(verify_request_receipt::<CommittedAgentBinding>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        ));
                    }
                    Command::RegisterLocalRuntimeIncarnation {
                        runtime,
                        incarnation,
                        observation,
                        reply,
                    } => {
                        let _ = reply.send(register_local_runtime_incarnation_transaction(
                            &mut connection,
                            runtime,
                            incarnation,
                            observation,
                        ));
                    }
                    Command::TransitionLocalRuntimeIncarnation { update, reply } => {
                        let _ = reply.send(transition_local_runtime_incarnation_transaction(
                            &mut connection,
                            update,
                        ));
                    }
                    Command::ReadLocalRuntimeLifecycleSnapshot {
                        runtime_id,
                        expected_incarnation_id,
                        reply,
                    } => {
                        let _ = reply.send(read_local_runtime_lifecycle_snapshot(
                            &connection,
                            &runtime_id,
                            &expected_incarnation_id,
                        ));
                    }
                    Command::ReadRuntimeStopObservation {
                        runtime_id,
                        expected_incarnation_id,
                        reply,
                    } => {
                        let _ = reply.send(read_runtime_stop_observation(
                            &connection,
                            &runtime_id,
                            &expected_incarnation_id,
                        ));
                    }
                    Command::ReadAgentRegistrySnapshot {
                        source_registry,
                        reply,
                    } => {
                        let _ = reply.send(agent_registry_cache::read_snapshot(
                            &connection,
                            &source_registry,
                        ));
                    }
                    Command::ReplaceAgentRegistrySnapshot { snapshot, reply } => {
                        let _ = reply.send(agent_registry_cache::replace_snapshot(
                            &mut connection,
                            snapshot,
                        ));
                    }
                    Command::ListWorkspaces { reply } => {
                        let _ = reply.send(list_workspaces(&connection));
                    }
                    Command::GetWorkspace {
                        workspace_id,
                        reply,
                    } => {
                        let _ = reply.send(load_workspace(&connection, &workspace_id));
                    }
                    Command::ListResourcesPage {
                        workspace_id,
                        after_created_at,
                        after_resource_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_resources_page(
                            &connection,
                            &workspace_id,
                            after_created_at.as_deref(),
                            after_resource_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::GetResourceRecord {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_record(
                            &connection,
                            &workspace_id,
                            &resource_id,
                        ));
                    }
                    Command::GetResourceDetail {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_detail_record(
                            &connection,
                            &workspace_id,
                            &resource_id,
                        ));
                    }
                    Command::ListResourceLocations {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let _ = reply.send(list_resource_location_views(
                            &connection,
                            &workspace_id,
                            &resource_id,
                        ));
                    }
                    Command::ListResourceRevisionsPage {
                        workspace_id,
                        resource_id,
                        after_revision_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_resource_revision_records_page(
                            &connection,
                            &workspace_id,
                            &resource_id,
                            after_revision_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::SearchResourcesPage {
                        workspace_id,
                        query,
                        kind,
                        freshness,
                        after_created_at,
                        after_resource_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(search_resources_page(
                            &connection,
                            &workspace_id,
                            query.as_deref(),
                            kind.as_deref(),
                            freshness.as_deref(),
                            after_created_at.as_deref(),
                            after_resource_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::ListResourceIndexKeyVersions {
                        workspace_id,
                        exclude_resource_id,
                        reply,
                    } => {
                        let result = resource_index::list_key_versions(
                            &connection,
                            &workspace_id,
                            exclude_resource_id.as_deref(),
                        );
                        let _ = reply.send(result);
                    }
                    Command::SearchResourceIndexCandidates {
                        workspace_id,
                        tokens_by_version,
                        kind,
                        freshness,
                        after_created_at,
                        after_resource_id,
                        limit,
                        reply,
                    } => {
                        let result = resource_index::search_candidates(
                            &connection,
                            &workspace_id,
                            &tokens_by_version,
                            kind.as_deref(),
                            freshness.as_deref(),
                            after_created_at.as_deref(),
                            after_resource_id.as_deref(),
                            limit,
                        );
                        let _ = reply.send(result);
                    }
                    Command::RecheckResourceIndexCandidate {
                        workspace_id,
                        resource_id,
                        revision_id,
                        source_digest,
                        reply,
                    } => {
                        let result = resource_index::candidate_is_current(
                            &connection,
                            &workspace_id,
                            &resource_id,
                            &revision_id,
                            &source_digest,
                        );
                        let _ = reply.send(result);
                    }
                    Command::GetResourceIndexState {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let result = rag_retrieval::read_index_state(
                            &connection,
                            &workspace_id,
                            &resource_id,
                        );
                        let _ = reply.send(result);
                    }
                    Command::ReplaceResourceTextIndex {
                        workspace_id,
                        resource_id,
                        revision_id,
                        source_digest,
                        index,
                        reply,
                    } => {
                        let result = resource_index::replace_current(
                            &mut connection,
                            &workspace_id,
                            &resource_id,
                            &revision_id,
                            &source_digest,
                            index.as_ref(),
                        );
                        let _ = reply.send(result);
                    }
                    Command::ReserveResourceIndexBlob {
                        workspace_id,
                        blob,
                        created_at,
                        expires_at,
                        reply,
                    } => {
                        let _ = reply.send(reserve_resource_index_blob_transaction(
                            &mut connection,
                            &workspace_id,
                            &blob,
                            &created_at,
                            &expires_at,
                        ));
                    }
                    Command::ClaimOrphanResourceIndexBlobs { now, limit, reply } => {
                        let _ = reply.send(claim_orphan_resource_index_blobs_transaction(
                            &mut connection,
                            &now,
                            limit,
                        ));
                    }
                    Command::FinishOrphanResourceIndexBlob {
                        workspace_id,
                        digest,
                        reply,
                    } => {
                        let _ = reply.send(finish_orphan_resource_index_blob_transaction(
                            &mut connection,
                            &workspace_id,
                            &digest,
                        ));
                    }
                    Command::ReserveResourceContentBlob {
                        workspace_id,
                        blob,
                        created_at,
                        expires_at,
                        reply,
                    } => {
                        let _ = reply.send(reserve_resource_content_blob_transaction(
                            &mut connection,
                            &workspace_id,
                            &blob,
                            &created_at,
                            &expires_at,
                        ));
                    }
                    Command::ClaimOrphanResourceContentBlobs { now, limit, reply } => {
                        let _ = reply.send(claim_orphan_resource_content_blobs_transaction(
                            &mut connection,
                            &now,
                            limit,
                        ));
                    }
                    Command::FinishOrphanResourceContentBlob {
                        workspace_id,
                        digest,
                        reply,
                    } => {
                        let _ = reply.send(finish_orphan_resource_content_blob_transaction(
                            &mut connection,
                            &workspace_id,
                            &digest,
                        ));
                    }
                    Command::GetCurrentResourceSummary {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let _ = reply.send(load_current_resource_summary(
                            &connection,
                            &workspace_id,
                            &resource_id,
                        ));
                    }
                    Command::CheckResourceTextIndexRebuildReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let result = verify_request_receipt::<ResourceTextIndexRebuildResult>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        );
                        let _ = reply.send(result);
                    }
                    Command::CheckResourceUploadCreateReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let result = verify_request_receipt::<ResourceUploadSessionRecord>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        );
                        let _ = reply.send(result);
                    }
                    Command::CheckResourceCreateReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let result = verify_request_receipt::<CommittedResource>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        );
                        let _ = reply.send(result);
                    }
                    Command::CommitResourceTextIndexRebuild {
                        request,
                        request_digest,
                        result,
                        index,
                        reply,
                    } => {
                        let outcome = commit_resource_text_index_rebuild_transaction(
                            &mut connection,
                            request,
                            request_digest,
                            result,
                            index,
                        );
                        let _ = reply.send(outcome);
                    }
                    Command::ReadResourceContent {
                        workspace_id,
                        resource_id,
                        revision_id,
                        maximum_bytes,
                        reply,
                    } => {
                        let _ = reply.send(read_resource_content_metadata(
                            &connection,
                            &workspace_id,
                            &resource_id,
                            revision_id.as_deref(),
                            maximum_bytes,
                        ));
                    }
                    Command::GetResourceContextDocumentStatus {
                        workspace_id,
                        resource_id,
                        reply,
                    } => {
                        let status = connection.query_row(
                            "SELECT json_extract(context_document_json, '$.status') FROM resources WHERE workspace_id = ?1 AND resource_id = ?2",
                            params![workspace_id, resource_id],
                            |row| {
                                let status: Option<String> = row.get(0)?;
                                Ok(status)
                            },
                        ).optional().map(|status| status.flatten()).map_err(map_database_error);
                        let _ = reply.send(status);
                    }
                    Command::SetContextDocumentStatus {
                        command,
                        blobs,
                        reply,
                    } => {
                        let result = set_context_document_status_transaction(
                            &mut connection,
                            blobs.as_ref(),
                            command,
                        );
                        let _ = reply.send(result);
                    }
                    Command::ListWorkspaceInstructionRevisions {
                        workspace_id,
                        after_revision,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_workspace_instruction_revisions(
                            &connection,
                            &workspace_id,
                            after_revision,
                            limit,
                        ));
                    }
                    Command::CreateTask {
                        commit,
                        state_ref,
                        occurrence_state_refs,
                        reply,
                    } => {
                        let _ = reply.send(create_task_transaction(
                            &mut connection,
                            *commit,
                            state_ref,
                            occurrence_state_refs,
                        ));
                    }
                    Command::GetTaskCreateReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ = reply.send(verify_request_receipt::<storage_core::CommittedTask>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        ));
                    }
                    Command::GetTaskSpecRevisionReceipt {
                        principal_id,
                        request_id,
                        request_payload,
                        reply,
                    } => {
                        let _ = reply.send(load_task_spec_revision_receipt(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_payload,
                        ));
                    }
                    Command::GetTaskLeadHandoffReceipt {
                        request_scope_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ = reply.send(load_task_lead_handoff_receipt(
                            &connection,
                            &request_scope_id,
                            &request_id,
                            &request_digest,
                        ));
                    }
                    Command::ReviseTaskSpec {
                        commit,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(revise_task_spec_transaction(
                            &mut connection,
                            *commit,
                            state_ref,
                        ));
                    }
                    Command::CommitTaskLeadHandoff {
                        commit,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(commit_task_lead_handoff_transaction(
                            &mut connection,
                            *commit,
                            state_ref,
                        ));
                    }
                    Command::AcceptInitialPlan {
                        commit,
                        task_state_ref,
                        step_state_refs,
                        proposal_consume,
                        reply,
                    } => {
                        let _ = reply.send(accept_initial_plan_transaction_inner(
                            &mut connection,
                            *commit,
                            task_state_ref,
                            step_state_refs,
                            proposal_consume.as_deref(),
                        ));
                    }
                    Command::ListPlanRevisions {
                        workspace_id,
                        task_id,
                        reply,
                    } => {
                        let _ =
                            reply.send(list_plan_revisions(&connection, &workspace_id, &task_id));
                    }
                    Command::ListSteps {
                        workspace_id,
                        task_id,
                        plan_revision,
                        reply,
                    } => {
                        let _ = reply.send(list_steps(
                            &connection,
                            &workspace_id,
                            &task_id,
                            plan_revision,
                        ));
                    }
                    Command::StartTaskPlanningSession {
                        start,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(start_task_planning_session_transaction(
                            &mut connection,
                            start,
                            state_ref,
                        ));
                    }
                    Command::GetAgentSession {
                        workspace_id,
                        agent_session_id,
                        reply,
                    } => {
                        let _ = reply.send(load_agent_session(
                            &connection,
                            &workspace_id,
                            &agent_session_id,
                        ));
                    }
                    Command::MarkStartingAgentSessionLost {
                        transition,
                        next,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(mark_starting_agent_session_lost_transaction(
                            &mut connection,
                            transition,
                            next,
                            state_ref,
                            "TASK_PLANNING",
                        ));
                    }
                    Command::SettleTaskPlanningSession {
                        transition,
                        next,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(settle_task_planning_session_transaction(
                            &mut connection,
                            transition,
                            next,
                            state_ref,
                        ));
                    }
                    Command::ActivateTaskPlanningSession {
                        activation,
                        session,
                        task,
                        session_state_ref,
                        task_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(activate_task_planning_session_transaction(
                            &mut connection,
                            activation,
                            session,
                            task,
                            session_state_ref,
                            task_state_ref,
                        ));
                    }
                    Command::ActivateAttemptExecutionSession {
                        activation,
                        session,
                        attempt,
                        session_state_ref,
                        attempt_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(activate_attempt_execution_session_transaction(
                            &mut connection,
                            activation,
                            session,
                            attempt,
                            session_state_ref,
                            attempt_state_ref,
                        ));
                    }
                    Command::CreateAgentHostInstance { host, reply } => {
                        let _ = reply.send(create_agent_host_instance_transaction(
                            &mut connection,
                            host,
                        ));
                    }
                    Command::TransitionAgentHostInstance {
                        runtime_id,
                        runtime_incarnation_id,
                        host_instance_id,
                        expected_state,
                        next_state,
                        occurred_at,
                        process_identity_ref,
                        reply,
                    } => {
                        let _ = reply.send(transition_agent_host_instance_transaction(
                            &mut connection,
                            &runtime_id,
                            &runtime_incarnation_id,
                            &host_instance_id,
                            &expected_state,
                            &next_state,
                            &occurred_at,
                            process_identity_ref.as_deref(),
                        ));
                    }
                    Command::GetAgentHostInstance {
                        runtime_id,
                        runtime_incarnation_id,
                        host_instance_id,
                        reply,
                    } => {
                        let _ = reply.send(load_agent_host_instance(
                            &connection,
                            &runtime_id,
                            &runtime_incarnation_id,
                            &host_instance_id,
                        ));
                    }
                    Command::ListAgentHostInstances {
                        runtime_id,
                        runtime_incarnation_id,
                        reply,
                    } => {
                        let _ = reply.send(list_agent_host_instances(
                            &connection,
                            &runtime_id,
                            &runtime_incarnation_id,
                        ));
                    }
                    Command::ListPriorAgentHostInstances {
                        runtime_id,
                        current_runtime_incarnation_id,
                        after_started_at,
                        after_host_instance_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_prior_agent_host_instances(
                            &connection,
                            &runtime_id,
                            &current_runtime_incarnation_id,
                            after_started_at.as_deref(),
                            after_host_instance_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::ListStartingTaskPlanningSessions {
                        workspace_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_starting_task_planning_sessions(
                            &connection,
                            &workspace_id,
                            limit,
                        ));
                    }
                    Command::GetTask {
                        workspace_id,
                        task_id,
                        reply,
                    } => {
                        let _ = reply.send(load_task_view(&connection, &workspace_id, &task_id));
                    }
                    Command::ListTaskSpecRevisions {
                        workspace_id,
                        task_id,
                        reply,
                    } => {
                        let _ = reply.send(list_task_spec_revisions(
                            &connection,
                            &workspace_id,
                            &task_id,
                        ));
                    }
                    Command::ListTasksPage {
                        workspace_id,
                        status,
                        conversation_id,
                        after_created_at,
                        after_task_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_tasks_page(
                            &connection,
                            &workspace_id,
                            status.as_deref(),
                            conversation_id.as_deref(),
                            after_created_at.as_deref(),
                            after_task_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::ListNeedsYouPage { request, reply } => {
                        let _ =
                            reply.send(needs_you::list_needs_you_page(&mut connection, request));
                    }
                    Command::GetUserRequestDetail {
                        workspace_id,
                        request_id,
                        reply,
                    } => {
                        let _ = reply.send(user_request_details::get_user_request_detail(
                            &connection,
                            &workspace_id,
                            &request_id,
                        ));
                    }
                    Command::CommitWorkspace { commit, reply } => {
                        let _ = reply.send(commit_workspace_transaction_with_dedup(
                            &mut connection,
                            commit.expected_version,
                            commit.workspace,
                            commit.draft,
                            commit.state_ref,
                            commit.request,
                            None,
                        ));
                    }
                    Command::GetWorkspaceCommitReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ = reply.send(verify_request_receipt::<CommittedWorkspace>(
                            &connection,
                            &principal_id,
                            &request_id,
                            &request_digest,
                        ));
                    }
                    Command::GetWorkspaceInstructionRevisionReceipt {
                        principal_id,
                        request_id,
                        request_digest,
                        reply,
                    } => {
                        let _ =
                            reply.send(verify_request_receipt::<
                                CommittedWorkspaceInstructionRevision,
                            >(
                                &connection, &principal_id, &request_id, &request_digest
                            ));
                    }
                    Command::ReadWorkspaceEvents {
                        workspace_id,
                        reply,
                    } => {
                        let _ = reply.send(read_workspace_events(&connection, &workspace_id));
                    }
                    Command::GetWorkspaceEvent {
                        workspace_id,
                        event_id,
                        reply,
                    } => {
                        let _ =
                            reply.send(read_workspace_event(&connection, &workspace_id, &event_id));
                    }
                    Command::ReadWorkspaceEventPage {
                        workspace_id,
                        origin_runtime_id,
                        after_sequence,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(read_workspace_event_page(
                            &mut connection,
                            &workspace_id,
                            &origin_runtime_id,
                            after_sequence,
                            limit,
                        ));
                    }
                    Command::SqliteVersion { reply } => {
                        let version = connection
                            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
                            .map_err(map_database_error);
                        let _ = reply.send(version);
                    }
                    Command::CreateResource {
                        request,
                        resource,
                        revision,
                        draft,
                        state_ref,
                        content_blob,
                        text_index,
                        location_id,
                        edge,
                        reply,
                    } => {
                        let result = create_resource_transaction(
                            &mut connection,
                            request,
                            resource,
                            revision,
                            draft,
                            state_ref,
                            content_blob,
                            text_index,
                            location_id,
                            None,
                            None,
                            None,
                            edge,
                        );
                        let _ = reply.send(result);
                    }
                    Command::CreateWorkspaceRoot {
                        commit,
                        resource_state_ref,
                        root_state_ref,
                        reply,
                    } => {
                        let result = create_workspace_root_transaction(
                            &mut connection,
                            commit,
                            resource_state_ref,
                            root_state_ref,
                        );
                        let _ = reply.send(result);
                    }
                    Command::ListWorkspaceRoots {
                        workspace_id,
                        status,
                        after_created_at,
                        after_workspace_root_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_workspace_roots_page(
                            &connection,
                            &workspace_id,
                            status.as_deref(),
                            after_created_at.as_deref(),
                            after_workspace_root_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::GetWorkspaceRoot {
                        workspace_id,
                        workspace_root_id,
                        reply,
                    } => {
                        let _ = reply.send(load_workspace_root(
                            &connection,
                            &workspace_id,
                            &workspace_root_id,
                        ));
                    }
                    Command::UpdateWorkspaceRootStatus {
                        commit,
                        root_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(update_workspace_root_status_transaction(
                            &mut connection,
                            commit,
                            root_state_ref,
                        ));
                    }
                    Command::ResumeWorkspaceRoot {
                        commit,
                        root_state_ref,
                        resource_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(resume_workspace_root_transaction(
                            &mut connection,
                            commit,
                            root_state_ref,
                            resource_state_ref,
                        ));
                    }
                    Command::GetWorkspaceRootStatusReceipt { request, reply } => {
                        let _ =
                            reply.send(get_workspace_root_status_receipt(&connection, &request));
                    }
                    Command::ListWorkspaceRootRevalidationCandidates {
                        runtime_id,
                        runtime_incarnation_id,
                        after_created_at,
                        after_workspace_root_id,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send(list_workspace_root_revalidation_candidates(
                            &connection,
                            &runtime_id,
                            &runtime_incarnation_id,
                            after_created_at.as_deref(),
                            after_workspace_root_id.as_deref(),
                            limit,
                        ));
                    }
                    Command::CommitWorkspaceRootRevalidation {
                        commit,
                        root_state_ref,
                        resource_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(commit_workspace_root_revalidation_transaction(
                            &mut connection,
                            commit,
                            root_state_ref,
                            resource_state_ref,
                        ));
                    }
                    Command::GetWorkspaceRootScanCandidate {
                        principal_id,
                        workspace_id,
                        workspace_root_id,
                        runtime_id,
                        runtime_incarnation_id,
                        reply,
                    } => {
                        let _ = reply.send(get_workspace_root_scan_candidate(
                            &mut connection,
                            &principal_id,
                            &workspace_id,
                            &workspace_root_id,
                            &runtime_id,
                            &runtime_incarnation_id,
                        ));
                    }
                    Command::GetWorkspaceRootScanReceipt { request, reply } => {
                        let _ = reply.send(get_workspace_root_scan_receipt(&connection, &request));
                    }
                    Command::CommitWorkspaceRootScan { commit, reply } => {
                        let _ = reply.send(commit_workspace_root_scan_transaction(
                            &mut connection,
                            blobs.as_ref(),
                            commit,
                        ));
                    }
                    Command::CreateResourceUpload {
                        request,
                        session,
                        draft,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(create_resource_upload_transaction(
                            &mut connection,
                            request,
                            session,
                            draft,
                            state_ref,
                        ));
                    }
                    Command::GetResourceUpload {
                        workspace_id,
                        upload_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_upload(
                            &connection,
                            &workspace_id,
                            &upload_id,
                        ));
                    }
                    Command::GetResourceUploadChunkReceipt { request, reply } => {
                        let _ =
                            reply.send(get_resource_upload_chunk_receipt(&connection, &request));
                    }
                    Command::GetCommittedResourceUpload {
                        principal_id,
                        upload_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_upload_commit_receipt(
                            &connection,
                            &principal_id,
                            &upload_id,
                        ));
                    }
                    Command::ResolveResourceUploadCommitReceipt {
                        principal_id,
                        request_id,
                        session,
                        reply,
                    } => {
                        let _ = reply.send(resolve_resource_upload_commit_receipt_transaction(
                            &mut connection,
                            &principal_id,
                            &request_id,
                            &session,
                        ));
                    }
                    Command::ListExpiredResourceUploads { now, limit, reply } => {
                        let _ = reply.send(list_expired_resource_uploads(&connection, &now, limit));
                    }
                    Command::ExpireResourceUpload {
                        expected_progress_version,
                        expired,
                        draft,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(expire_resource_upload_transaction(
                            &mut connection,
                            expected_progress_version,
                            expired,
                            draft,
                            state_ref,
                        ));
                    }
                    Command::FailResourceUpload {
                        expected_version,
                        expected_progress_version,
                        failed,
                        draft,
                        state_ref,
                        reply,
                    } => {
                        let _ = reply.send(fail_resource_upload_transaction(
                            &mut connection,
                            expected_version,
                            expected_progress_version,
                            failed,
                            draft,
                            state_ref,
                        ));
                    }
                    Command::ReserveResourceUploadBlob {
                        workspace_id,
                        upload_id,
                        request_id,
                        chunk_index,
                        digest,
                        size_bytes,
                        created_at,
                        expires_at,
                        reply,
                    } => {
                        let _ = reply.send(reserve_resource_upload_blob_transaction(
                            &mut connection,
                            ResourceUploadBlobReservation {
                                workspace_id: &workspace_id,
                                upload_id: &upload_id,
                                request_id: &request_id,
                                chunk_index,
                                chunk_digest: &digest,
                                size_bytes,
                                created_at: &created_at,
                                expires_at: &expires_at,
                            },
                        ));
                    }
                    Command::ClaimOrphanResourceUploadBlobs { now, limit, reply } => {
                        let _ = reply.send(claim_orphan_resource_upload_blobs_transaction(
                            &mut connection,
                            &now,
                            limit,
                        ));
                    }
                    Command::FinishOrphanResourceUploadBlob {
                        workspace_id,
                        digest,
                        reply,
                    } => {
                        let _ = reply.send(finish_orphan_resource_upload_blob_transaction(
                            &mut connection,
                            &workspace_id,
                            &digest,
                        ));
                    }
                    Command::GetResourceUploadChunks {
                        workspace_id,
                        upload_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_upload_chunks(
                            &connection,
                            &workspace_id,
                            &upload_id,
                        ));
                    }
                    Command::GetResourceUploadBlobDigests {
                        workspace_id,
                        upload_id,
                        reply,
                    } => {
                        let _ = reply.send(load_resource_upload_blob_digests(
                            &connection,
                            &workspace_id,
                            &upload_id,
                        ));
                    }
                    Command::PutResourceUploadChunk {
                        chunk,
                        blob,
                        expected_progress_version,
                        completion_event,
                        completion_state_ref,
                        reply,
                    } => {
                        let _ = reply.send(put_resource_upload_chunk_transaction(
                            &mut connection,
                            chunk,
                            blob,
                            expected_progress_version,
                            completion_event,
                            completion_state_ref,
                        ));
                    }
                    Command::CommitResourceUpload {
                        request,
                        request_alias,
                        resource,
                        revision,
                        draft,
                        state_ref,
                        upload_commit,
                        content_blob,
                        text_index,
                        location_id,
                        context_document,
                        reply,
                    } => {
                        let result = create_resource_transaction(
                            &mut connection,
                            request,
                            resource,
                            revision,
                            draft,
                            state_ref,
                            content_blob,
                            text_index,
                            location_id,
                            upload_commit,
                            context_document,
                            request_alias,
                            None,
                        );
                        let _ = reply.send(result);
                    }
                    Command::CreateWorkspaceInstructionRevision {
                        request,
                        expected_version,
                        workspace,
                        instruction_revision,
                        draft,
                        state_ref,
                        reply,
                    } => {
                        let result = create_workspace_instruction_revision_transaction(
                            &mut connection,
                            request,
                            expected_version,
                            workspace,
                            instruction_revision,
                            draft,
                            state_ref,
                        );
                        let _ = reply.send(result);
                    }
                    Command::Shutdown => {
                        // Truncate WAL on orderly writer shutdown so restart
                        // does not inherit unbounded -wal growth.
                        let _ = connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                        break;
                    }
                }
            }
        }
        Err(error) => {
            let _ = ready.send(Err(error));
        }
    }
}
