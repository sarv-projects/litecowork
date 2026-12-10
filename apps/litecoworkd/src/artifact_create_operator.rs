//! B-30 `POST /v1/artifacts` create Operator (007-T07 create slice).
//!
//! UserAuthored `text/plain`|`text/markdown` only. Export, Imported, TaskGenerated,
//! Saved View, and ConversationOrigin remain refuse-closed / out of this route.

#![allow(clippy::result_large_err)]

use super::*;
use sha2::{Digest, Sha256};
use storage_core::{
    ArtifactContentRecord, ArtifactCreateStore, ArtifactRecord, ArtifactSource,
    ArtifactVersionRecord, CreateArtifact, EventDraft, ResourceRecord, ResourceRevisionRecord,
    WorkspaceCreateRequest,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateArtifactRequest {
    kind: String,
    display_name: String,
    media_type: String,
    content: String,
    #[serde(default)]
    source: CreateArtifactSourceBody,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum CreateArtifactSourceBody {
    UserAuthored,
    Imported {
        #[allow(dead_code)]
        resource_id: String,
        #[allow(dead_code)]
        revision_id: String,
    },
    TaskGenerated {
        #[allow(dead_code)]
        task_id: String,
        #[allow(dead_code)]
        attempt_id: String,
    },
    RichPresentationSavedView {
        #[allow(dead_code)]
        conversation_id: String,
        #[allow(dead_code)]
        message_id: String,
        #[allow(dead_code)]
        presentation_id: String,
        #[allow(dead_code)]
        message_digest: String,
        #[allow(dead_code)]
        presentation_digest: String,
    },
}

impl Default for CreateArtifactSourceBody {
    fn default() -> Self {
        Self::UserAuthored
    }
}

fn valid_create_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn create_error(error: StoreError) -> Response {
    match error {
        StoreError::Invalid(ref message) if message == "ARTIFACT_CREATE_SOURCE_NOT_IMPLEMENTED" => {
            operator_error(
                StatusCode::NOT_IMPLEMENTED,
                "UNAVAILABLE",
                "This Artifact create source is not available yet",
            )
        }
        StoreError::Invalid(ref message)
            if message == "CONVERSATION_ORIGIN_REQUIRES_SCHEMA_V40" =>
        {
            operator_error(
                StatusCode::BAD_REQUEST,
                "INVALID_ARGUMENT",
                "Conversation origin requires schema v40",
            )
        }
        StoreError::Invalid(ref message)
            if message == "USER_TEXT_ARTIFACT_LIMIT_OR_MEDIA_INVALID" =>
        {
            operator_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "INVALID_ARGUMENT",
                "Only managed text/plain or text/markdown Artifacts up to 1 MiB can be created",
            )
        }
        StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "IDEMPOTENCY_CONFLICT",
            "This request ID was already used for another command",
        ),
        other => super::artifact_operator::artifact_error(other),
    }
}

pub(super) async fn create_user_authored_artifact(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<CreateArtifactRequest>,
) -> Result<Response, Response> {
    let workspace_id = authorized_data_workspace(&state, &headers)?.workspace_id;
    let request_id = idempotency_key(&headers)?;
    let kind = body.kind.trim();
    let display_name = body.display_name.trim();
    let media_type = super::artifact_capabilities::normalize_media_type(&body.media_type);
    if !valid_create_token(kind)
        || display_name.is_empty()
        || display_name.chars().count() > 240
        || media_type.is_empty()
        || media_type.len() > 160
    {
        return Err(operator_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Artifact create metadata is invalid",
        ));
    }
    match body.source {
        CreateArtifactSourceBody::UserAuthored => {}
        _ => {
            return Err(operator_error(
                StatusCode::NOT_IMPLEMENTED,
                "UNAVAILABLE",
                "This Artifact create source is not available yet",
            ));
        }
    }
    if super::artifact_capabilities::require_edit_supported(&media_type).is_err()
        || !super::artifact_operator::editable_text_media_type(&media_type)
    {
        return Err(operator_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "INVALID_ARGUMENT",
            "Only managed text/plain or text/markdown Artifacts up to 1 MiB can be created",
        ));
    }
    let content_bytes =
        super::artifact_operator::prepare_append_text_bytes(&media_type, &body.content)?;

    let artifact_id = idempotent_id("art", &state.principal_id, &request_id, "artifact-create");
    let resource_id = idempotent_id(
        "res",
        &state.principal_id,
        &request_id,
        "artifact-create-resource",
    );
    let revision_id = idempotent_id(
        "rrev",
        &state.principal_id,
        &request_id,
        "artifact-create-revision",
    );
    let correlation_id = idempotent_id("cor", &state.principal_id, &request_id, "artifact-create");
    let authored_by = json!({"principal_id": state.principal_id.clone(), "kind": "USER"});
    let provenance = json!({
        "source_inputs": [],
        "transformations": [{"operation": "user.artifact_create", "inputs": []}],
        "tool_reports": []
    });

    let content_digest = {
        let mut hasher = Sha256::new();
        hasher.update(&content_bytes);
        format!("sha256:{:x}", hasher.finalize())
    };
    let request_payload = create_replay_payload(
        &workspace_id,
        &artifact_id,
        &resource_id,
        &revision_id,
        &media_type,
        kind,
        display_name,
        &content_digest,
        content_bytes.len() as u64,
        &provenance,
        &authored_by,
    );
    let replay_store = state.store.clone();
    let replay_principal = state.principal_id.clone();
    let replay_workspace = workspace_id.clone();
    let replay_request_id = request_id.clone();
    let replay = tokio::task::spawn_blocking(move || {
        replay_store.resolve_artifact_create_replay(
            &replay_principal,
            &replay_workspace,
            &replay_request_id,
            &request_payload,
        )
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Artifact create replay check did not complete",
        )
    })?
    .map_err(create_error)?;
    if let Some(committed) = replay {
        let mut response = (
            StatusCode::OK,
            Json(json!({
                "artifact": committed.artifact,
                "version": committed.version,
                "resource": committed.resource,
                "resource_revision": committed.resource_revision,
                "replayed": true,
            })),
        )
            .into_response();
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        return Ok(response);
    }

    let store = state.store.clone();
    let principal_id = state.principal_id.clone();
    let runtime_id = state.runtime_id.clone();
    let media_type_for_stage = media_type.clone();
    let workspace_for_stage = workspace_id.clone();
    let staged = tokio::task::spawn_blocking(move || {
        store.stage_managed_artifact_create_blob(
            &principal_id,
            &workspace_for_stage,
            &media_type_for_stage,
            &content_bytes,
        )
    })
    .await
    .map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Artifact create staging did not complete",
        )
    })?
    .map_err(create_error)?;

    let now = operator_now().map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Artifact create could not be initialized",
        )
    })?;
    let event_ctx = event_context(&runtime_id, &correlation_id).map_err(|_| {
        operator_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Artifact create events could not be initialized",
        )
    })?;
    let event_id = |label: &str| idempotent_id("ev", &state.principal_id, &request_id, label);

    let artifact = ArtifactRecord {
        artifact_id: artifact_id.clone(),
        workspace_id: workspace_id.clone(),
        resource_id: resource_id.clone(),
        task_id: None,
        kind: kind.to_owned(),
        display_name: display_name.to_owned(),
        current_version: 1,
        library_status: "TRANSIENT".to_owned(),
        created_at: now.clone(),
        version: 1,
    };
    let resource = ResourceRecord {
        resource_id: resource_id.clone(),
        workspace_id: workspace_id.clone(),
        kind: "ARTIFACT".to_owned(),
        provider_identity: json!({}),
        identity_digest: None,
        display_name: display_name.to_owned(),
        current_revision_id: Some(revision_id.clone()),
        sensitivity: "PERSONAL".to_owned(),
        provenance: provenance.clone(),
        created_at: now.clone(),
        updated_at: now.clone(),
        version: 1,
    };
    let resource_revision = ResourceRevisionRecord {
        resource_revision_id: revision_id.clone(),
        resource_id: resource_id.clone(),
        parent_revision_ids: Vec::new(),
        provider_revision: None,
        content_digest: Some(staged.digest.clone()),
        size_bytes: Some(staged.size_bytes),
        media_type: Some(media_type.clone()),
        observed_at: now.clone(),
        created_by: authored_by.clone(),
    };
    let version = ArtifactVersionRecord {
        artifact_id: artifact_id.clone(),
        version: 1,
        resource_revision_id: revision_id.clone(),
        input_refs: Vec::new(),
        content: ArtifactContentRecord::ManagedBlob {
            storage_ref: staged.clone(),
            content_digest: staged.digest.clone(),
            media_type: media_type.clone(),
            size_bytes: staged.size_bytes,
        },
        provenance: provenance.clone(),
        created_by_attempt: None,
        verification_refs: Vec::new(),
        created_at: now.clone(),
    };

    let mut create = CreateArtifact {
        request: WorkspaceCreateRequest {
            principal_id: state.principal_id.clone(),
            request_id: request_id.clone(),
            request_payload: json!({}),
        },
        workspace_id: workspace_id.clone(),
        source: ArtifactSource::UserAuthored,
        conversation_origin: None,
        media_type: media_type.clone(),
        artifact_id: artifact_id.clone(),
        resource_id: resource_id.clone(),
        artifact: artifact.clone(),
        resource: resource.clone(),
        resource_revision: resource_revision.clone(),
        version: version.clone(),
        resource_created_event: EventDraft {
            event_id: event_id("artifact-create-resource-created"),
            workspace_id: workspace_id.clone(),
            entity_type: "Resource".to_owned(),
            entity_id: resource_id.clone(),
            origin_runtime_id: runtime_id.clone(),
            entity_revision: 1,
            hlc_timestamp: event_ctx.hlc_timestamp.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "resource.created.v1".to_owned(),
            payload: json!({
                "resource_id": resource_id,
                "workspace_id": workspace_id,
                "kind": "ARTIFACT",
                "provenance": provenance,
                "aggregate_version": 1
            }),
            recorded_at: now.clone(),
        },
        resource_revision_event: EventDraft {
            event_id: event_id("artifact-create-resource-revision"),
            workspace_id: workspace_id.clone(),
            entity_type: "Resource".to_owned(),
            entity_id: resource_id.clone(),
            origin_runtime_id: runtime_id.clone(),
            entity_revision: 1,
            hlc_timestamp: event_ctx.hlc_timestamp.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "resource.revision.observed.v1".to_owned(),
            payload: json!({
                "resource_id": resource_id,
                "resource_revision_id": revision_id,
                "parent_revision_ids": [],
                "content_digest": staged.digest,
                "observed_at": now
            }),
            recorded_at: now.clone(),
        },
        artifact_created_event: EventDraft {
            event_id: event_id("artifact-create-artifact-created"),
            workspace_id: workspace_id.clone(),
            entity_type: "Artifact".to_owned(),
            entity_id: artifact_id.clone(),
            origin_runtime_id: runtime_id.clone(),
            entity_revision: 1,
            hlc_timestamp: event_ctx.hlc_timestamp.clone(),
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "artifact.created.v1".to_owned(),
            payload: json!({
                "artifact_id": artifact_id,
                "resource_id": resource_id,
                "workspace_id": workspace_id,
                "kind": kind,
                "display_name": display_name,
                "library_status": "TRANSIENT",
                "aggregate_version": 1
            }),
            recorded_at: now.clone(),
        },
        artifact_version_event: EventDraft {
            event_id: event_id("artifact-create-artifact-version"),
            workspace_id: workspace_id.clone(),
            entity_type: "Artifact".to_owned(),
            entity_id: artifact_id.clone(),
            origin_runtime_id: runtime_id,
            entity_revision: 1,
            hlc_timestamp: event_ctx.hlc_timestamp,
            correlation_id: correlation_id.clone(),
            causation_id: None,
            schema_version: 1,
            event_type: "artifact.version.created.v1".to_owned(),
            payload: json!({
                "artifact_id": artifact_id,
                "version": 1,
                "resource_id": resource_id,
                "resource_revision_id": revision_id,
                "input_refs": [],
                "content_kind": "MANAGED_BLOB",
                "content_digest": staged.digest,
                "storage_ref": staged,
                "aggregate_version": 1
            }),
            recorded_at: now,
        },
    };
    create.request.request_payload = create_request_payload_for_operator(&create);

    let store = state.store.clone();
    let committed = tokio::task::spawn_blocking(move || store.create_artifact(create))
        .await
        .map_err(|_| {
            operator_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Artifact create did not complete",
            )
        })?
        .map_err(create_error)?;

    let status = if committed.replayed {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    let mut response = (
        status,
        Json(json!({
            "artifact": committed.artifact,
            "version": committed.version,
            "resource": committed.resource,
            "resource_revision": committed.resource_revision,
            "replayed": committed.replayed,
        })),
    )
        .into_response();
    if let Ok(value) = header::HeaderValue::from_str(&correlation_id) {
        response
            .headers_mut()
            .insert(header::HeaderName::from_static("x-correlation-id"), value);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

fn create_request_payload_for_operator(create: &CreateArtifact) -> serde_json::Value {
    let ArtifactContentRecord::ManagedBlob {
        content_digest,
        media_type,
        size_bytes,
        ..
    } = &create.version.content
    else {
        return json!({});
    };
    json!({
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

fn create_replay_payload(
    workspace_id: &str,
    artifact_id: &str,
    resource_id: &str,
    revision_id: &str,
    media_type: &str,
    kind: &str,
    display_name: &str,
    content_digest: &str,
    size_bytes: u64,
    provenance: &serde_json::Value,
    authored_by: &serde_json::Value,
) -> serde_json::Value {
    json!({
        "operation": "artifact.create.v1",
        "workspace_id": workspace_id,
        "artifact_id": artifact_id,
        "resource_id": resource_id,
        "source": ArtifactSource::UserAuthored,
        "conversation_origin": null,
        "media_type": media_type,
        "kind": kind,
        "display_name": display_name,
        "task_id": null,
        "library_status": "TRANSIENT",
        "content_digest": content_digest,
        "content_media_type": media_type,
        "content_size_bytes": size_bytes,
        "input_refs": [],
        "provenance": provenance,
        "verification_refs": [],
        "created_by_attempt": null,
        "resource_revision_id": revision_id,
        "authored_by": authored_by,
    })
}

#[cfg(test)]
mod artifact_create_operator_tests {
    use super::*;

    #[test]
    fn artifact_create_operator_request_payload_matches_store_fingerprint_shape() {
        let blob = storage_core::BlobRef {
            digest: "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                .to_owned(),
            size_bytes: 5,
            media_type: "text/plain".to_owned(),
        };
        let create = CreateArtifact {
            request: WorkspaceCreateRequest {
                principal_id: "owner".to_owned(),
                request_id: "req-1".to_owned(),
                request_payload: json!({}),
            },
            workspace_id: "ws".to_owned(),
            source: ArtifactSource::UserAuthored,
            conversation_origin: None,
            media_type: "text/plain".to_owned(),
            artifact_id: "art_1".to_owned(),
            resource_id: "res_1".to_owned(),
            artifact: ArtifactRecord {
                artifact_id: "art_1".to_owned(),
                workspace_id: "ws".to_owned(),
                resource_id: "res_1".to_owned(),
                task_id: None,
                kind: "document".to_owned(),
                display_name: "Note".to_owned(),
                current_version: 1,
                library_status: "TRANSIENT".to_owned(),
                created_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
                version: 1,
            },
            resource: ResourceRecord {
                resource_id: "res_1".to_owned(),
                workspace_id: "ws".to_owned(),
                kind: "ARTIFACT".to_owned(),
                provider_identity: json!({}),
                identity_digest: None,
                display_name: "Note".to_owned(),
                current_revision_id: Some("rrev_1".to_owned()),
                sensitivity: "PERSONAL".to_owned(),
                provenance: json!({"source_inputs":[],"transformations":[],"tool_reports":[]}),
                created_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
                updated_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
                version: 1,
            },
            resource_revision: ResourceRevisionRecord {
                resource_revision_id: "rrev_1".to_owned(),
                resource_id: "res_1".to_owned(),
                parent_revision_ids: vec![],
                provider_revision: None,
                content_digest: Some(blob.digest.clone()),
                size_bytes: Some(5),
                media_type: Some("text/plain".to_owned()),
                observed_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
                created_by: json!({"principal_id":"owner","kind":"USER"}),
            },
            version: ArtifactVersionRecord {
                artifact_id: "art_1".to_owned(),
                version: 1,
                resource_revision_id: "rrev_1".to_owned(),
                input_refs: vec![],
                content: ArtifactContentRecord::ManagedBlob {
                    content_digest: blob.digest.clone(),
                    media_type: "text/plain".to_owned(),
                    size_bytes: 5,
                    storage_ref: blob,
                },
                provenance: json!({"source_inputs":[],"transformations":[],"tool_reports":[]}),
                created_by_attempt: None,
                verification_refs: vec![],
                created_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
            },
            resource_created_event: EventDraft {
                event_id: "ev1".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Resource".to_owned(),
                entity_id: "res_1".to_owned(),
                origin_runtime_id: "rt".to_owned(),
                entity_revision: 1,
                hlc_timestamp: "2026-12-04T15:00:00.000000000Z".to_owned(),
                correlation_id: "cor".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "resource.created.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
            },
            resource_revision_event: EventDraft {
                event_id: "ev2".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Resource".to_owned(),
                entity_id: "res_1".to_owned(),
                origin_runtime_id: "rt".to_owned(),
                entity_revision: 1,
                hlc_timestamp: "2026-12-04T15:00:00.000000000Z".to_owned(),
                correlation_id: "cor".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "resource.revision.observed.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
            },
            artifact_created_event: EventDraft {
                event_id: "ev3".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Artifact".to_owned(),
                entity_id: "art_1".to_owned(),
                origin_runtime_id: "rt".to_owned(),
                entity_revision: 1,
                hlc_timestamp: "2026-12-04T15:00:00.000000000Z".to_owned(),
                correlation_id: "cor".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "artifact.created.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
            },
            artifact_version_event: EventDraft {
                event_id: "ev4".to_owned(),
                workspace_id: "ws".to_owned(),
                entity_type: "Artifact".to_owned(),
                entity_id: "art_1".to_owned(),
                origin_runtime_id: "rt".to_owned(),
                entity_revision: 1,
                hlc_timestamp: "2026-12-04T15:00:00.000000000Z".to_owned(),
                correlation_id: "cor".to_owned(),
                causation_id: None,
                schema_version: 1,
                event_type: "artifact.version.created.v1".to_owned(),
                payload: json!({}),
                recorded_at: "2026-12-04T15:00:00.000000000Z".to_owned(),
            },
        };
        let payload = create_request_payload_for_operator(&create);
        assert_eq!(payload["operation"], "artifact.create.v1");
        assert_eq!(payload["source"]["kind"], "USER_AUTHORED");
        assert_eq!(payload["media_type"], "text/plain");
        assert_eq!(payload["content_size_bytes"], 5);
        assert_eq!(payload["library_status"], "TRANSIENT");
        assert_eq!(
            create_replay_payload(
                "ws",
                "art_1",
                "res_1",
                "rrev_1",
                "text/plain",
                "document",
                "Note",
                &"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                5,
                &create.version.provenance,
                &create.resource_revision.created_by,
            ),
            payload,
        );
    }

    #[test]
    fn artifact_create_operator_defaults_source_to_user_authored() {
        let body: CreateArtifactRequest = serde_json::from_value(json!({
            "kind": "document",
            "display_name": "Note",
            "media_type": "text/plain",
            "content": "hi"
        }))
        .expect("parse");
        assert!(matches!(
            body.source,
            CreateArtifactSourceBody::UserAuthored
        ));
    }

    #[test]
    fn artifact_create_operator_parses_user_authored_source_tag() {
        let body: CreateArtifactRequest = serde_json::from_value(json!({
            "kind": "document",
            "display_name": "Note",
            "media_type": "text/markdown",
            "content": "# Hi\n",
            "source": { "kind": "USER_AUTHORED" }
        }))
        .expect("parse");
        assert!(matches!(
            body.source,
            CreateArtifactSourceBody::UserAuthored
        ));
    }
}
