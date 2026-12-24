#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use storage_core::{BlobRef, DomainEvent, EventStore, StateStore};

    #[derive(Clone, Default)]
    struct MemoryStore(Arc<Mutex<Vec<CommittedWorkspace>>>);

    impl StateStore for MemoryStore {
        fn get_workspace(&self, workspace_id: &str) -> Result<Option<Workspace>, StoreError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .last()
                .filter(|row| row.workspace.workspace_id == workspace_id)
                .map(|row| row.workspace.clone()))
        }

        fn list_workspaces(&self) -> Result<Vec<Workspace>, StoreError> {
            let rows = self.0.lock().expect("lock");
            let mut latest = BTreeMap::new();
            for row in rows.iter() {
                latest.insert(row.workspace.workspace_id.clone(), row.workspace.clone());
            }
            let mut workspaces = latest.into_values().collect::<Vec<_>>();
            workspaces.sort_by(|left, right| {
                left.created_at
                    .cmp(&right.created_at)
                    .then_with(|| left.workspace_id.cmp(&right.workspace_id))
            });
            Ok(workspaces)
        }

        fn commit_workspace(
            &self,
            expected_version: Option<u64>,
            workspace: Workspace,
            draft: EventDraft,
        ) -> Result<CommittedWorkspace, StoreError> {
            let mut rows = self.0.lock().expect("lock");
            let current = rows.last().map(|row| row.workspace.version);
            if current != expected_version {
                return Err(StoreError::Conflict {
                    expected: expected_version,
                    actual: current,
                });
            }
            let event = DomainEvent {
                event_id: draft.event_id,
                workspace_id: draft.workspace_id,
                entity_type: draft.entity_type,
                entity_id: draft.entity_id,
                origin_runtime_id: draft.origin_runtime_id,
                origin_sequence: current.unwrap_or(0) + 1,
                entity_revision: draft.entity_revision,
                hlc_timestamp: draft.hlc_timestamp,
                correlation_id: draft.correlation_id,
                causation_id: draft.causation_id,
                schema_version: draft.schema_version,
                event_type: draft.event_type,
                payload: draft.payload,
                aggregate_state_ref: storage_core::AggregateStateRef {
                    blob: BlobRef {
                        digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                        size_bytes: 1,
                        media_type: "application/json".to_owned(),
                    },
                    entity_revision: workspace.version,
                    record_schema_version: RECORD_SCHEMA_VERSION,
                },
                recorded_at: draft.recorded_at,
                payload_digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            };
            let result = CommittedWorkspace { workspace, event };
            rows.push(result.clone());
            Ok(result)
        }
    }

    impl EventStore for MemoryStore {
        fn read_workspace_events(
            &self,
            _workspace_id: &str,
        ) -> Result<Vec<DomainEvent>, StoreError> {
            Ok(self
                .0
                .lock()
                .expect("lock")
                .iter()
                .map(|row| row.event.clone())
                .collect())
        }

        fn read_workspace_event_page(
            &self,
            workspace_id: &str,
            origin_runtime_id: &str,
            after_sequence: u64,
            limit: usize,
        ) -> Result<storage_core::WorkspaceEventReplayPage, StoreError> {
            if workspace_id.trim().is_empty()
                || origin_runtime_id.trim().is_empty()
                || !(1..=storage_core::MAX_WORKSPACE_EVENT_REPLAY_PAGE_SIZE).contains(&limit)
            {
                return Err(StoreError::Invalid(
                    "workspace event replay page request is invalid".to_owned(),
                ));
            }
            let mut events: Vec<_> = self
                .read_workspace_events(workspace_id)?
                .into_iter()
                .filter(|event| {
                    event.workspace_id == workspace_id
                        && event.origin_runtime_id == origin_runtime_id
                })
                .collect();
            events.sort_by_key(|event| event.origin_sequence);
            let head_sequence = events.last().map_or(0, |event| event.origin_sequence);
            let retained_from_sequence = events.first().map(|event| event.origin_sequence);
            let cursor_is_ahead = after_sequence > head_sequence;
            let entries: Vec<_> = events
                .iter()
                .filter(|event| event.origin_sequence > after_sequence)
                .take(limit + 1)
                .map(|event| storage_core::WorkspaceEventReplayEntry {
                    origin_sequence: event.origin_sequence,
                    event_id: event.event_id.clone(),
                    entity_type: event.entity_type.clone(),
                    entity_id: event.entity_id.clone(),
                    entity_revision: event.entity_revision,
                    event_type: event.event_type.clone(),
                })
                .collect();
            let has_more = entries.len() > limit;
            let events: Vec<_> = entries.into_iter().take(limit).collect();
            let mut expected = after_sequence.saturating_add(1);
            let mut has_gap = false;
            for event in &events {
                if event.origin_sequence != expected {
                    has_gap = true;
                }
                expected = event.origin_sequence.saturating_add(1);
            }
            if !cursor_is_ahead && expected <= head_sequence && !has_more {
                has_gap = true;
            }
            if !cursor_is_ahead && after_sequence < head_sequence && events.is_empty() {
                has_gap = true;
            }
            Ok(storage_core::WorkspaceEventReplayPage {
                head_sequence,
                retained_from_sequence,
                events,
                has_more,
                has_gap,
                cursor_is_ahead,
            })
        }
    }

    fn event_context(id: &str, time: &str) -> EventContext {
        EventContext {
            event_id: id.to_owned(),
            origin_runtime_id: "runtime-1".to_owned(),
            hlc_timestamp: time.to_owned(),
            correlation_id: "correlation-1".to_owned(),
            causation_id: None,
            recorded_at: time.to_owned(),
        }
    }

    #[test]
    fn creates_local_workspace_with_empty_scope_and_created_event() {
        let service = WorkspaceService::new(MemoryStore::default());
        let created = service
            .create(CreateWorkspace {
                workspace_id: "workspace-1".to_owned(),
                name: "  My Workspace  ".to_owned(),
                owner_principal_id: "owner-1".to_owned(),
                event: event_context("event-1", "2026-10-06T10:00:00Z"),
            })
            .expect("workspace created");

        assert_eq!(created.workspace.name, "My Workspace");
        assert_eq!(
            created.workspace.replication_policy,
            ReplicationPolicy::LocalOnly
        );
        assert!(created.workspace.replication_scope_root_ids.is_empty());
        assert_eq!(created.workspace.version, 1);
        assert_eq!(created.event.event_type, "workspace.created.v1");
    }

    #[test]
    fn refuses_selected_folders_without_any_selected_root() {
        let service = WorkspaceService::new(MemoryStore::default());
        service
            .create(CreateWorkspace {
                workspace_id: "workspace-1".to_owned(),
                name: "Workspace".to_owned(),
                owner_principal_id: "owner-1".to_owned(),
                event: event_context("event-1", "2026-10-06T10:00:00Z"),
            })
            .expect("workspace created");

        let result = service.change_replication_policy(ChangeReplicationPolicy {
            workspace_id: "workspace-1".to_owned(),
            expected_version: 1,
            policy: ReplicationPolicy::SelectedFolders,
            replication_scope_root_ids: Vec::new(),
            event: event_context("event-2", "2026-10-06T10:01:00Z"),
        });

        assert!(matches!(result, Err(StoreError::Invalid(_))));
    }

    #[test]
    fn refuses_duplicate_selected_workspace_root_ids() {
        let service = WorkspaceService::new(MemoryStore::default());
        service
            .create(CreateWorkspace {
                workspace_id: "workspace-duplicate-root".to_owned(),
                name: "Workspace".to_owned(),
                owner_principal_id: "owner-1".to_owned(),
                event: event_context("event-duplicate-root-create", "2026-10-06T10:00:00Z"),
            })
            .expect("Workspace created");

        let result = service.change_replication_policy(ChangeReplicationPolicy {
            workspace_id: "workspace-duplicate-root".to_owned(),
            expected_version: 1,
            policy: ReplicationPolicy::SelectedFolders,
            replication_scope_root_ids: vec!["root-1".to_owned(), "root-1".to_owned()],
            event: event_context("event-duplicate-root-policy", "2026-10-06T10:01:00Z"),
        });

        assert!(matches!(result, Err(StoreError::Invalid(_))));
    }
}

#[cfg(test)]
mod context_document_purge_domain_tests {
    use super::*;
    use std::sync::Mutex;
    use storage_core::{
        ContextDocumentPurgeReplicaKind, ContextDocumentPurgeTarget,
        PendingContextDocumentPurgeTarget, PendingEmptyContextDocumentPurge,
    };

    #[derive(Default)]
    struct RecordingPurgeStore {
        begin: Mutex<Option<ContextDocumentPurgeStartCommand>>,
        deletion_status: Mutex<Option<ContextDocumentDeletionStatus>>,
    }

    impl ContextDocumentStatusStore for RecordingPurgeStore {
        fn set_context_document_status(
            &self,
            _command: ContextDocumentStatusCommand,
        ) -> Result<CommittedContextDocumentStatus, StoreError> {
            Err(StoreError::Busy)
        }
    }

    impl ContextDocumentPurgeStore for RecordingPurgeStore {
        fn begin_context_document_purge(
            &self,
            command: ContextDocumentPurgeStartCommand,
        ) -> Result<CommittedContextDocumentPurge, StoreError> {
            *self.begin.lock().expect("begin lock") = Some(command);
            Err(StoreError::Busy)
        }

        fn get_context_document_deletion_status(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _principal_id: &str,
        ) -> Result<Option<ContextDocumentDeletionStatus>, StoreError> {
            Ok(self.deletion_status.lock().expect("status lock").clone())
        }

        fn list_pending_context_document_purge_targets(
            &self,
            _limit: usize,
        ) -> Result<Vec<PendingContextDocumentPurgeTarget>, StoreError> {
            Ok(Vec::new())
        }

        fn list_pending_empty_context_document_purge_plans(
            &self,
            _limit: usize,
        ) -> Result<Vec<PendingEmptyContextDocumentPurge>, StoreError> {
            Ok(Vec::new())
        }

        fn acknowledge_context_document_purge_target_if_object_physically_removed(
            &self,
            _command: AcknowledgeContextDocumentPurgeTargetCommand,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }

        fn complete_empty_context_document_purge_plan_if_verified_empty(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _manifest_digest: &str,
            _event: ContextDocumentStatusEventContext,
        ) -> Result<bool, StoreError> {
            Ok(false)
        }
    }

    fn purge_event_context() -> EventContext {
        EventContext {
            event_id: "event-purge-1".to_owned(),
            origin_runtime_id: "runtime-1".to_owned(),
            hlc_timestamp: "2026-10-15T10:00:00Z".to_owned(),
            correlation_id: "correlation-1".to_owned(),
            causation_id: None,
            recorded_at: "2026-10-15T10:00:00Z".to_owned(),
        }
    }

    fn begin_command(workspace_id: &str) -> BeginContextDocumentPurge {
        BeginContextDocumentPurge {
            workspace_id: workspace_id.to_owned(),
            resource_id: "resource-1".to_owned(),
            principal_id: "owner-1".to_owned(),
            request_id: "request-1".to_owned(),
            expected_version: 4,
            event: purge_event_context(),
        }
    }

    #[test]
    fn begin_builds_canonical_deletion_pending_replay_payload() {
        let store = RecordingPurgeStore::default();
        let service = ResourceService::new(store);

        assert!(matches!(
            service.begin_context_document_purge(begin_command("workspace-1")),
            Err(StoreError::Busy)
        ));
        let recorded = service
            .store
            .begin
            .lock()
            .expect("begin lock")
            .clone()
            .expect("storage begin called");

        assert_eq!(
            recorded.request_payload,
            json!({
                "workspace_id": "workspace-1",
                "resource_id": "resource-1",
                "status": "DELETION_PENDING",
                "expected_version": 4,
            })
        );
        assert_eq!(recorded.event.event_id, "event-purge-1");
    }

    #[test]
    fn begin_rejects_nul_identity_before_calling_storage() {
        let store = RecordingPurgeStore::default();
        let service = ResourceService::new(store);

        assert!(matches!(
            service.begin_context_document_purge(begin_command("workspace\0-1")),
            Err(StoreError::Invalid(_))
        ));
        assert!(service.store.begin.lock().expect("begin lock").is_none());
    }

    #[test]
    fn deletion_status_get_delegates_owner_scope_to_storage() {
        let store = RecordingPurgeStore::default();
        *store.deletion_status.lock().expect("status lock") = Some(ContextDocumentDeletionStatus {
            resource_id: "resource-1".to_owned(),
            status: storage_core::ContextDocumentPurgeStatus::DeletionPending,
            manifest_digest: Some(format!("sha256:{}", "a".repeat(64))),
            required_replica_count: 1,
            acknowledged_replica_count: 0,
            updated_at: "2026-10-15T10:00:00Z".to_owned(),
        });
        let service = ResourceService::new(store);

        let status = service
            .get_context_document_deletion_status("workspace-1", "resource-1", "owner-1")
            .expect("status lookup")
            .expect("owner-visible status");

        assert_eq!(
            status.status,
            storage_core::ContextDocumentPurgeStatus::DeletionPending
        );
        assert_eq!(status.required_replica_count, 1);
    }

    #[derive(Default)]
    struct ReconcilePurgeStore {
        calls: Mutex<Vec<&'static str>>,
        targets: Vec<PendingContextDocumentPurgeTarget>,
        empty_plans: Vec<PendingEmptyContextDocumentPurge>,
        acknowledgements: Mutex<Vec<AcknowledgeContextDocumentPurgeTargetCommand>>,
    }

    impl ContextDocumentStatusStore for ReconcilePurgeStore {
        fn set_context_document_status(
            &self,
            _command: ContextDocumentStatusCommand,
        ) -> Result<CommittedContextDocumentStatus, StoreError> {
            Err(StoreError::Busy)
        }
    }

    impl ContextDocumentPurgeStore for ReconcilePurgeStore {
        fn begin_context_document_purge(
            &self,
            _command: ContextDocumentPurgeStartCommand,
        ) -> Result<CommittedContextDocumentPurge, StoreError> {
            Err(StoreError::Busy)
        }

        fn get_context_document_deletion_status(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _principal_id: &str,
        ) -> Result<Option<ContextDocumentDeletionStatus>, StoreError> {
            Ok(None)
        }

        fn list_pending_context_document_purge_targets(
            &self,
            _limit: usize,
        ) -> Result<Vec<PendingContextDocumentPurgeTarget>, StoreError> {
            self.calls.lock().expect("calls lock").push("list_targets");
            Ok(self.targets.clone())
        }

        fn list_pending_empty_context_document_purge_plans(
            &self,
            _limit: usize,
        ) -> Result<Vec<PendingEmptyContextDocumentPurge>, StoreError> {
            self.calls.lock().expect("calls lock").push("list_empty");
            Ok(self.empty_plans.clone())
        }

        fn acknowledge_context_document_purge_target_if_object_physically_removed(
            &self,
            command: AcknowledgeContextDocumentPurgeTargetCommand,
        ) -> Result<bool, StoreError> {
            self.calls.lock().expect("calls lock").push("acknowledge");
            self.acknowledgements
                .lock()
                .expect("ack lock")
                .push(command);
            Ok(true)
        }

        fn complete_empty_context_document_purge_plan_if_verified_empty(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _manifest_digest: &str,
            _event: ContextDocumentStatusEventContext,
        ) -> Result<bool, StoreError> {
            self.calls
                .lock()
                .expect("calls lock")
                .push("complete_empty");
            Ok(true)
        }
    }

    impl ResourceStore for ReconcilePurgeStore {
        fn create_resource(
            &self,
            _request: WorkspaceCreateRequest,
            _resource: ResourceRecord,
            _revision: storage_core::ResourceRevisionRecord,
            _event: EventDraft,
            _content: Vec<u8>,
        ) -> Result<storage_core::CommittedResource, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn read_resource_content(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
        ) -> Result<Option<storage_core::StoredResourceContent>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn get_resource_record(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
        ) -> Result<Option<ResourceRecord>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn get_resource_detail(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
        ) -> Result<Option<storage_core::ResourceDetailRecord>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn list_resource_locations(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
        ) -> Result<Option<Vec<storage_core::ResourceLocationViewRecord>>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn list_resource_revisions_page(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _after_revision_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<storage_core::ResourceRevisionViewRecord>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn read_resource_content_bounded(
            &self,
            _workspace_id: &str,
            _resource_id: &str,
            _revision_id: Option<&str>,
            _maximum_bytes: u64,
        ) -> Result<Option<storage_core::StoredResourceContent>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn search_resources_page(
            &self,
            _workspace_id: &str,
            _query: Option<&str>,
            _kind: Option<&str>,
            _freshness: Option<&str>,
            _after_created_at: Option<&str>,
            _after_resource_id: Option<&str>,
            _limit: usize,
        ) -> Result<Vec<storage_core::ResourceSearchRecord>, StoreError> {
            unreachable!("not used by purge reconciliation")
        }

        fn collect_orphan_resource_index_blobs(
            &self,
            _now: &str,
            _limit: usize,
        ) -> Result<usize, StoreError> {
            self.calls.lock().expect("calls lock").push("collect_index");
            Ok(2)
        }

        fn collect_orphan_resource_content_blobs(
            &self,
            _now: &str,
            _limit: usize,
        ) -> Result<usize, StoreError> {
            self.calls
                .lock()
                .expect("calls lock")
                .push("collect_content");
            Ok(3)
        }
    }

    fn status_event_context(event_id: String) -> ContextDocumentStatusEventContext {
        ContextDocumentStatusEventContext {
            event_id,
            origin_runtime_id: "runtime-1".to_owned(),
            hlc_timestamp: "2026-10-15T10:00:00Z".to_owned(),
            correlation_id: "correlation-1".to_owned(),
            causation_id: None,
            recorded_at: "2026-10-15T10:00:00Z".to_owned(),
        }
    }

    #[test]
    fn reconciliation_collects_before_ack_and_supplies_completion_event_context() {
        let store = ReconcilePurgeStore {
            targets: vec![PendingContextDocumentPurgeTarget {
                workspace_id: "workspace-1".to_owned(),
                resource_id: "resource-1".to_owned(),
                manifest_digest: format!("sha256:{}", "a".repeat(64)),
                target: ContextDocumentPurgeTarget {
                    replica_ref: "blob-ref-1".to_owned(),
                    replica_kind: ContextDocumentPurgeReplicaKind::Blob,
                    runtime_id: None,
                    runtime_incarnation_id: None,
                    target_revision_ids: vec!["revision-1".to_owned()],
                    target_upload_chunk_refs: Vec::new(),
                },
            }],
            empty_plans: vec![PendingEmptyContextDocumentPurge {
                workspace_id: "workspace-1".to_owned(),
                resource_id: "resource-empty".to_owned(),
                manifest_digest: format!("sha256:{}", "b".repeat(64)),
            }],
            ..ReconcilePurgeStore::default()
        };
        let service = ResourceService::new(store);
        let mut event_number = 0;

        let result = service
            .reconcile_context_document_purges("2026-10-15T10:00:00Z", 10, || {
                event_number += 1;
                Ok(status_event_context(format!("event-{event_number}")))
            })
            .expect("reconcile");

        assert_eq!(result.collected_index_objects, 2);
        assert_eq!(result.collected_content_objects, 3);
        assert_eq!(result.targets_considered, 1);
        assert_eq!(result.targets_acknowledged, 1);
        assert_eq!(result.empty_plans_considered, 1);
        assert_eq!(result.empty_plans_completed, 1);
        assert_eq!(event_number, 3);
        assert_eq!(
            service.store.calls.lock().expect("calls lock").as_slice(),
            [
                "list_targets",
                "list_empty",
                "collect_index",
                "collect_content",
                "acknowledge",
                "complete_empty",
            ]
        );
        let acknowledgements = service.store.acknowledgements.lock().expect("ack lock");
        assert_eq!(acknowledgements[0].event.event_id, "event-1");
        assert_eq!(acknowledgements[0].completion_event.event_id, "event-2");
    }
}
