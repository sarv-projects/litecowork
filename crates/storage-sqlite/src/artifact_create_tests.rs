//! 007-T02 atomic Artifact create store tests (B-30).
use super::*;
use storage_core::{
    ArtifactContentRecord, ArtifactCreateStore, ArtifactRecord, ArtifactSource,
    ArtifactVersionRecord, BlobPurpose, ConversationOrigin, CreateArtifact, EventDraft,
    ResourceRecord, ResourceRevisionRecord, WorkspaceCreateRequest,
};

fn create_payload(create: &CreateArtifact) -> serde_json::Value {
    let ArtifactContentRecord::ManagedBlob {
        content_digest,
        media_type,
        size_bytes,
        ..
    } = &create.version.content
    else {
        panic!("managed blob");
    };
    serde_json::json!({
        "operation": "artifact.create.v1",
        "workspace_id": create.workspace_id,
        "artifact_id": create.artifact_id,
        "resource_id": create.resource_id,
        "source": create.source,
        "conversation_origin": create.conversation_origin,
        "media_type": create.media_type,
        "kind": create.artifact.kind,
        "display_name": create.artifact.display_name,
        "task_id": create.artifact.task_id,
        "library_status": create.artifact.library_status,
        "content_digest": content_digest,
        "content_media_type": media_type,
        "content_size_bytes": size_bytes,
        "input_refs": create.version.input_refs,
        "provenance": create.version.provenance,
        "verification_refs": create.version.verification_refs,
        "created_by_attempt": create.version.created_by_attempt,
        "resource_revision_id": create.resource_revision.resource_revision_id,
        "authored_by": create.resource_revision.created_by,
    })
}

fn user_authored_create(
    store: &SqliteWorkspaceStore,
    request_id: &str,
    bytes: &[u8],
) -> CreateArtifact {
    user_authored_create_with_media(store, request_id, bytes, "text/plain")
}

fn user_authored_create_with_media(
    store: &SqliteWorkspaceStore,
    request_id: &str,
    bytes: &[u8],
    media_type: &str,
) -> CreateArtifact {
    // Fixture staging may run against archived Workspaces to assert create refuse
    // rules; Operator create uses stage_managed_artifact_create_blob (owner+ACTIVE).
    let blob = store
        .inner
        .blobs
        .put(
            "workspace-artifact",
            BlobPurpose::Artifact,
            bytes,
            media_type,
        )
        .expect("stage create blob");
    let now = "2026-12-04T15:00:00.000000000Z".to_owned();
    let revision_id = format!("create-revision-{request_id}");
    let provenance = serde_json::json!({
        "source_inputs": [],
        "transformations": [],
        "tool_reports": []
    });
    let artifact = ArtifactRecord {
        artifact_id: format!("artifact-{request_id}"),
        workspace_id: "workspace-artifact".to_owned(),
        resource_id: format!("resource-{request_id}"),
        task_id: None,
        kind: "document".to_owned(),
        display_name: "Created note".to_owned(),
        current_version: 1,
        library_status: "TRANSIENT".to_owned(),
        created_at: now.clone(),
        version: 1,
    };
    let resource = ResourceRecord {
        resource_id: artifact.resource_id.clone(),
        workspace_id: artifact.workspace_id.clone(),
        kind: "ARTIFACT".to_owned(),
        provider_identity: serde_json::json!({}),
        identity_digest: None,
        display_name: artifact.display_name.clone(),
        current_revision_id: Some(revision_id.clone()),
        sensitivity: "PERSONAL".to_owned(),
        provenance: provenance.clone(),
        created_at: now.clone(),
        updated_at: now.clone(),
        version: 1,
    };
    let resource_revision = ResourceRevisionRecord {
        resource_revision_id: revision_id.clone(),
        resource_id: resource.resource_id.clone(),
        provider_revision: None,
        content_digest: Some(blob.digest.clone()),
        size_bytes: Some(bytes.len() as u64),
        media_type: Some(media_type.to_owned()),
        observed_at: now.clone(),
        created_by: serde_json::json!({"principal_id":"owner-local"}),
        parent_revision_ids: vec![],
    };
    let version = ArtifactVersionRecord {
        artifact_id: artifact.artifact_id.clone(),
        version: 1,
        resource_revision_id: revision_id,
        input_refs: vec![],
        content: ArtifactContentRecord::ManagedBlob {
            storage_ref: blob.clone(),
            content_digest: digest(bytes),
            media_type: media_type.to_owned(),
            size_bytes: bytes.len() as u64,
        },
        provenance: provenance.clone(),
        created_by_attempt: None,
        verification_refs: vec![],
        created_at: now.clone(),
    };
    let mut create = CreateArtifact {
        request: WorkspaceCreateRequest {
            principal_id: "owner-local".to_owned(),
            request_id: request_id.to_owned(),
            request_payload: serde_json::json!({}),
        },
        workspace_id: "workspace-artifact".to_owned(),
        source: ArtifactSource::UserAuthored,
        conversation_origin: None,
        media_type: media_type.to_owned(),
        artifact_id: artifact.artifact_id.clone(),
        resource_id: artifact.resource_id.clone(),
        artifact,
        resource,
        resource_revision,
        version,
        resource_created_event: EventDraft {
            event_id: format!("ev-resource-created-{request_id}"),
            workspace_id: "workspace-artifact".to_owned(),
            entity_type: "Resource".to_owned(),
            entity_id: format!("resource-{request_id}"),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 1,
            hlc_timestamp: now.clone(),
            correlation_id: format!("corr-{request_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "resource.created.v1".to_owned(),
            payload: serde_json::json!({"resource_id": format!("resource-{request_id}")}),
            recorded_at: now.clone(),
        },
        resource_revision_event: EventDraft {
            event_id: format!("ev-resource-revision-{request_id}"),
            workspace_id: "workspace-artifact".to_owned(),
            entity_type: "Resource".to_owned(),
            entity_id: format!("resource-{request_id}"),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 1,
            hlc_timestamp: now.clone(),
            correlation_id: format!("corr-{request_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "resource.revision.observed.v1".to_owned(),
            payload: serde_json::json!({"resource_id": format!("resource-{request_id}")}),
            recorded_at: now.clone(),
        },
        artifact_created_event: EventDraft {
            event_id: format!("ev-artifact-created-{request_id}"),
            workspace_id: "workspace-artifact".to_owned(),
            entity_type: "Artifact".to_owned(),
            entity_id: format!("artifact-{request_id}"),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 1,
            hlc_timestamp: now.clone(),
            correlation_id: format!("corr-{request_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "artifact.created.v1".to_owned(),
            payload: serde_json::json!({
                "artifact_id": format!("artifact-{request_id}"),
                "resource_id": format!("resource-{request_id}")
            }),
            recorded_at: now.clone(),
        },
        artifact_version_event: EventDraft {
            event_id: format!("ev-artifact-version-{request_id}"),
            workspace_id: "workspace-artifact".to_owned(),
            entity_type: "Artifact".to_owned(),
            entity_id: format!("artifact-{request_id}"),
            origin_runtime_id: "runtime-local".to_owned(),
            entity_revision: 1,
            hlc_timestamp: now.clone(),
            correlation_id: format!("corr-{request_id}"),
            causation_id: None,
            schema_version: 1,
            event_type: "artifact.version.created.v1".to_owned(),
            payload: serde_json::json!({
                "artifact_id": format!("artifact-{request_id}"),
                "version": 1
            }),
            recorded_at: now,
        },
    };
    create.request.request_payload = create_payload(&create);
    create
}

#[test]
fn artifact_create_user_authored_atomic_commit_persists_resource_artifact_version_events_and_receipt()
{
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");
    let create = user_authored_create(&store, "create-ok", b"first version");
    let committed = store.create_artifact(create).expect("create");
    assert!(!committed.replayed);
    assert_eq!(committed.artifact.current_version, 1);
    assert_eq!(committed.version.version, 1);
    assert_eq!(committed.events[2].event_type, "artifact.created.v1");
    assert_eq!(committed.events[3].event_type, "artifact.version.created.v1");

    let connection = Connection::open(state_database(&directory)).unwrap();
    let artifact_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
        .unwrap();
    let version_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM artifact_versions", [], |row| row.get(0))
        .unwrap();
    let event_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM domain_events WHERE type IN ('artifact.created.v1','artifact.version.created.v1','resource.created.v1','resource.revision.observed.v1')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let receipt_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_dedup WHERE request_id = 'create-ok'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(artifact_count, 1);
    assert_eq!(version_count, 1);
    assert_eq!(event_count, 4);
    assert_eq!(receipt_count, 1);
}

#[test]
fn artifact_create_user_authored_markdown_media_type_is_admitted() {
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");
    let create =
        user_authored_create_with_media(&store, "create-md", b"# Hello\n", "text/markdown");
    let committed = store
        .create_artifact(create)
        .unwrap_or_else(|error| panic!("markdown create failed: {error:?}"));
    assert!(!committed.replayed);
    match &committed.version.content {
        ArtifactContentRecord::ManagedBlob { media_type, .. } => {
            assert_eq!(media_type, "text/markdown");
        }
        other => panic!("expected managed markdown, got {other:?}"),
    }
}

#[test]
fn artifact_create_replay_returns_original_receipt_and_same_payload_conflicts() {
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");
    let create = user_authored_create(&store, "create-replay", b"replay body");
    let first = store.create_artifact(create.clone()).expect("create");
    let second = store.create_artifact(create.clone()).expect("replay");
    assert!(!first.replayed);
    assert!(second.replayed);
    assert_eq!(first.artifact.artifact_id, second.artifact.artifact_id);

    let mut conflicting = create;
    conflicting.artifact.display_name = "changed".to_owned();
    conflicting.request.request_payload = create_payload(&conflicting);
    assert!(matches!(
        store.create_artifact(conflicting),
        Err(StoreError::Conflict { .. })
    ));
}

#[test]
fn artifact_create_refuses_archived_workspace_foreign_principal_and_conversation_origin() {
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");

    let mut foreign = user_authored_create(&store, "create-foreign", b"x");
    foreign.request.principal_id = "other-owner".to_owned();
    foreign.request.request_payload = create_payload(&foreign);
    assert!(matches!(
        store.create_artifact(foreign),
        Err(StoreError::NotFound)
    ));

    let mut with_origin = user_authored_create(&store, "create-origin", b"y");
    with_origin.conversation_origin = Some(ConversationOrigin {
        conversation_id: "conversation-1".to_owned(),
        message_id: "message-1".to_owned(),
    });
    with_origin.request.request_payload = create_payload(&with_origin);
    let committed_origin = store
        .create_artifact(with_origin)
        .expect("conversation origin must persist on schema >= v40");
    {
        let connection = Connection::open(state_database(&directory)).unwrap();
        let persisted_origin: (Option<String>, Option<String>) = connection
            .query_row(
                "SELECT source_conversation_id, source_message_id FROM artifacts WHERE artifact_id = ?1",
                [&committed_origin.artifact.artifact_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            persisted_origin,
            (
                Some("conversation-1".to_owned()),
                Some("message-1".to_owned())
            )
        );
    }

    {
        let connection = Connection::open(state_database(&directory)).unwrap();
        connection
            .execute(
                "UPDATE workspaces SET status = 'ARCHIVED' WHERE workspace_id = 'workspace-artifact'",
                [],
            )
            .unwrap();
    }
    let archived = user_authored_create(&store, "create-archived", b"z");
    assert!(matches!(
        store.create_artifact(archived),
        Err(StoreError::NotFound)
    ));
    let connection = Connection::open(state_database(&directory)).unwrap();
    let artifact_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(artifact_count, 1);
}

#[test]
fn artifact_create_imported_does_not_change_source_resource_kind() {
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");
    {
        let mut connection = Connection::open(state_database(&directory)).unwrap();
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .unwrap();
        let tx = connection.transaction().unwrap();
        tx.execute(
            "INSERT INTO resources(resource_id, workspace_id, kind, provider_identity_json, display_name, current_revision_id, sensitivity, provenance_json, created_at, updated_at, version) VALUES ('source-resource', 'workspace-artifact', 'CONNECTOR_OBJECT', '{}', 'Source', NULL, 'PERSONAL', '{}', '2026-12-04T15:00:00Z', '2026-12-04T15:00:00Z', 1)",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO resource_revisions(resource_revision_id, resource_id, content_digest, size_bytes, media_type, observed_at, created_by_json) VALUES ('source-r1', 'source-resource', 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 4, 'text/plain', '2026-12-04T15:00:00Z', '{}')",
            [],
        )
        .unwrap();
        tx.execute(
            "UPDATE resources SET current_revision_id = 'source-r1' WHERE resource_id = 'source-resource'",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let mut create = user_authored_create(&store, "create-imported", b"from import");
    create.source = ArtifactSource::Imported {
        resource_id: "source-resource".to_owned(),
        revision_id: "source-r1".to_owned(),
    };
    create.version.input_refs = vec![serde_json::json!({
        "workspace_id": "workspace-artifact",
        "resource_id": "source-resource",
        "revision_id": "source-r1"
    })];
    create.request.request_payload = create_payload(&create);
    let committed = store.create_artifact(create).expect("imported create");
    assert_eq!(committed.artifact.library_status, "TRANSIENT");

    let connection = Connection::open(state_database(&directory)).unwrap();
    let source_kind: String = connection
        .query_row(
            "SELECT kind FROM resources WHERE resource_id = 'source-resource'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(source_kind, "CONNECTOR_OBJECT");
    let edge_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM dependency_edges WHERE source_resource_id = 'source-resource' AND artifact_id = 'artifact-create-imported'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(edge_count, 1);
}

#[test]
fn artifact_create_stage_managed_blob_requires_owner_and_active_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let store = test_store(&directory, Duration::from_secs(1));
    create_workspace(&store, "workspace-artifact");

    let blob = store
        .stage_managed_artifact_create_blob(
            "owner-local",
            "workspace-artifact",
            "text/plain",
            b"staged",
        )
        .expect("owner active stage");
    assert_eq!(blob.size_bytes, 6);
    assert_eq!(blob.media_type, "text/plain");

    assert!(matches!(
        store.stage_managed_artifact_create_blob(
            "other-owner",
            "workspace-artifact",
            "text/plain",
            b"nope",
        ),
        Err(StoreError::NotFound)
    ));

    {
        let connection = Connection::open(state_database(&directory)).unwrap();
        connection
            .execute(
                "UPDATE workspaces SET status = 'ARCHIVED' WHERE workspace_id = 'workspace-artifact'",
                [],
            )
            .unwrap();
    }
    assert!(matches!(
        store.stage_managed_artifact_create_blob(
            "owner-local",
            "workspace-artifact",
            "text/markdown",
            b"# archived\n",
        ),
        Err(StoreError::NotFound)
    ));
}
