//! Bounded file-write candidate proposal builder (005-T08).
//!
//! Validates Attempt-scoped candidate bytes and builds the closed
//! `FileReplacementTarget` JSON shape. Creating the managed ResourceRevision
//! and Trust/dispatch admission remain separate Transaction owners; this module
//! never writes the Workspace filesystem.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "TaskAttemptService mounts the proposal path in later 005-T08 slices"
    )
)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use storage_core::{
    EventDraft, ResourceRecord, ResourceRevisionRecord, ResourceStore, StoreError,
    WorkspaceCreateRequest,
};

/// Hard ceiling matching domain-effects `FileReplacementTarget.content_bytes`.
pub(crate) const FILE_PROPOSAL_MAX_BYTES: usize = 1_048_576;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FileProposalError {
    EmptyCandidate,
    OverBound { bytes: usize },
    InvalidRelativePath,
    InvalidDigest,
    InvalidStepId,
    AttemptMismatch,
    Storage(String),
}

impl std::fmt::Display for FileProposalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyCandidate => write!(formatter, "candidate bytes are empty"),
            Self::OverBound { bytes } => {
                write!(
                    formatter,
                    "candidate exceeds {FILE_PROPOSAL_MAX_BYTES} bytes ({bytes})"
                )
            }
            Self::InvalidRelativePath => write!(formatter, "target relative path is unsafe"),
            Self::InvalidDigest => write!(formatter, "digest is not a sha256 hex digest"),
            Self::InvalidStepId => write!(formatter, "Plan Step identity is invalid"),
            Self::AttemptMismatch => {
                write!(formatter, "candidate Attempt identity does not match admission")
            }
            Self::Storage(detail) => write!(formatter, "storage error: {detail}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateCapture {
    pub attempt_id: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileProposalRequest {
    pub admitted_attempt_id: String,
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub target_relative_path: String,
    pub base_revision_digest: String,
    pub plan_action_digest: String,
    pub content_resource_id: String,
    pub content_revision_id: String,
    pub capture: CandidateCapture,
}

/// Recompute the content digest and refuse oversized or empty candidates.
pub(crate) fn digest_candidate_bytes(bytes: &[u8]) -> Result<String, FileProposalError> {
    if bytes.is_empty() {
        return Err(FileProposalError::EmptyCandidate);
    }
    if bytes.len() > FILE_PROPOSAL_MAX_BYTES {
        return Err(FileProposalError::OverBound {
            bytes: bytes.len(),
        });
    }
    Ok(format!("sha256:{}", hex_sha256(bytes)))
}

/// Build the closed FILE_REPLACEMENT target JSON without touching storage or disk.
pub(crate) fn build_file_replacement_target(
    request: &FileProposalRequest,
) -> Result<Value, FileProposalError> {
    if request.capture.attempt_id != request.admitted_attempt_id {
        return Err(FileProposalError::AttemptMismatch);
    }
    if !valid_workspace_relative_path(&request.target_relative_path) {
        return Err(FileProposalError::InvalidRelativePath);
    }
    for digest in [
        request.base_revision_digest.as_str(),
        request.plan_action_digest.as_str(),
    ] {
        if !valid_digest(digest) {
            return Err(FileProposalError::InvalidDigest);
        }
    }
    let content_digest = digest_candidate_bytes(&request.capture.bytes)?;
    Ok(json!({
        "kind": "FILE_REPLACEMENT",
        "workspace_root_id": request.workspace_root_id,
        "target_relative_path": request.target_relative_path,
        "base_revision_digest": request.base_revision_digest,
        "content": {
            "workspace_id": request.workspace_id,
            "resource_id": request.content_resource_id,
            "revision_id": request.content_revision_id,
        },
        "content_digest": content_digest,
        "content_bytes": request.capture.bytes.len() as u64,
        "plan_action_digest": request.plan_action_digest,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommittedCandidateResource {
    pub resource_id: String,
    pub revision_id: String,
    pub content_digest: String,
}

/// Persist Attempt-scoped candidate bytes as a managed ResourceRevision with
/// `provenance.created_by_attempt`. Creates no grant, Approval, Effect, or filesystem write.
pub(crate) fn commit_attempt_candidate_resource<S: ResourceStore>(
    store: &S,
    workspace_id: &str,
    principal_id: &str,
    runtime_id: &str,
    attempt_id: &str,
    resource_id: &str,
    revision_id: &str,
    request_id: &str,
    display_name: &str,
    capture: &CandidateCapture,
    observed_at: &str,
) -> Result<CommittedCandidateResource, FileProposalError> {
    if capture.attempt_id != attempt_id {
        return Err(FileProposalError::AttemptMismatch);
    }
    let content_digest = digest_candidate_bytes(&capture.bytes)?;
    let provenance = json!({
        "source_inputs": [],
        "transformations": [],
        "tool_reports": [],
        "created_by_attempt": attempt_id,
    });
    store
        .create_resource(
            WorkspaceCreateRequest {
                principal_id: principal_id.to_owned(),
                request_id: request_id.to_owned(),
                request_payload: json!({
                    "operation": "task.file_candidate.v1",
                    "workspace_id": workspace_id,
                    "resource_id": resource_id,
                    "attempt_id": attempt_id,
                    "content_digest": content_digest,
                    "size_bytes": capture.bytes.len(),
                }),
            },
            ResourceRecord {
                resource_id: resource_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                kind: "FILE".to_owned(),
                provider_identity: json!({}),
                identity_digest: None,
                display_name: display_name.to_owned(),
                current_revision_id: Some(revision_id.to_owned()),
                sensitivity: "PERSONAL".to_owned(),
                provenance,
                created_at: observed_at.to_owned(),
                updated_at: observed_at.to_owned(),
                version: 1,
            },
            ResourceRevisionRecord {
                resource_revision_id: revision_id.to_owned(),
                resource_id: resource_id.to_owned(),
                parent_revision_ids: Vec::new(),
                provider_revision: None,
                content_digest: Some(content_digest.clone()),
                size_bytes: Some(capture.bytes.len() as u64),
                media_type: Some("application/octet-stream".to_owned()),
                observed_at: observed_at.to_owned(),
                created_by: json!({
                    "kind": "ATTEMPT",
                    "attempt_id": attempt_id,
                }),
            },
            EventDraft {
                event_id: format!("event-{resource_id}"),
                workspace_id: workspace_id.to_owned(),
                entity_type: "Resource".to_owned(),
                entity_id: resource_id.to_owned(),
                origin_runtime_id: runtime_id.to_owned(),
                entity_revision: 1,
                hlc_timestamp: observed_at.to_owned(),
                correlation_id: format!("event-{resource_id}"),
                causation_id: None,
                schema_version: 1,
                event_type: "resource.created.v1".to_owned(),
                payload: json!({
                    "resource_id": resource_id,
                    "workspace_id": workspace_id,
                    "kind": "FILE",
                    "aggregate_version": 1,
                    "created_by_attempt": attempt_id,
                }),
                recorded_at: observed_at.to_owned(),
            },
            capture.bytes.clone(),
        )
        .map_err(map_store_error)?;
    Ok(CommittedCandidateResource {
        resource_id: resource_id.to_owned(),
        revision_id: revision_id.to_owned(),
        content_digest,
    })
}

fn map_store_error(error: StoreError) -> FileProposalError {
    FileProposalError::Storage(error.to_string())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn valid_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_workspace_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.chars().count() <= 4096
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains("//")
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|segment| segment != "." && segment != "..")
}

#[cfg(test)]
mod task_file_proposal_tests {
    use super::*;
    use domain_effects::{EffectRecord, EffectState, ExecutionMethod};

    fn sample_digest(label: &str) -> String {
        let digest = Sha256::digest(label.as_bytes());
        format!(
            "sha256:{}",
            digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        )
    }

    fn sample_request(bytes: Vec<u8>) -> FileProposalRequest {
        FileProposalRequest {
            admitted_attempt_id: "attempt-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            workspace_root_id: "root-1".to_owned(),
            target_relative_path: "src/main.rs".to_owned(),
            base_revision_digest: sample_digest("base"),
            plan_action_digest: sample_digest("plan"),
            content_resource_id: "resource-1".to_owned(),
            content_revision_id: "revision-1".to_owned(),
            capture: CandidateCapture {
                attempt_id: "attempt-1".to_owned(),
                bytes,
            },
        }
    }

    #[test]
    fn task_file_proposal_builds_a_domain_accepted_file_replacement_target() {
        let request = sample_request(b"replacement body".to_vec());
        let target = build_file_replacement_target(&request).expect("build target");
        let expected_digest = digest_candidate_bytes(b"replacement body").unwrap();
        let effect = EffectRecord {
            effect_id: "effect-1".to_owned(),
            task_id: "task-1".to_owned(),
            attempt_id: "attempt-1".to_owned(),
            capability_ref: Some(json!({"capability_id": "workspace.file.replace"})),
            operation: "workspace.file.replace".to_owned(),
            target: target.clone(),
            idempotency_key: Some("file-write-1".to_owned()),
            state: EffectState::Proposed,
            request_digest: sample_digest("request"),
            capability_invocation_id: "inv-1".to_owned(),
            execution_method: ExecutionMethod::DeterministicLocal,
            dispatch_ordinal: 0,
            result_ref: None,
            observed_state: None,
            verification_ref: None,
            created_at: "2026-11-29T00:00:00Z".to_owned(),
            updated_at: "2026-11-29T00:00:00Z".to_owned(),
            version: 1,
        };
        assert!(
            effect.validate().is_ok(),
            "built target must pass EffectRecord::validate: {target}"
        );
        assert_eq!(
            target.get("content_digest").and_then(Value::as_str),
            Some(expected_digest.as_str())
        );
    }

    #[test]
    fn task_file_proposal_refuses_attempt_mismatch_traversal_and_oversize() {
        let mut mismatched = sample_request(b"ok".to_vec());
        mismatched.capture.attempt_id = "other-attempt".to_owned();
        assert_eq!(
            build_file_replacement_target(&mismatched),
            Err(FileProposalError::AttemptMismatch)
        );

        let mut traversal = sample_request(b"ok".to_vec());
        traversal.target_relative_path = "../secret".to_owned();
        assert_eq!(
            build_file_replacement_target(&traversal),
            Err(FileProposalError::InvalidRelativePath)
        );

        let oversized = vec![0_u8; FILE_PROPOSAL_MAX_BYTES + 1];
        assert!(matches!(
            digest_candidate_bytes(&oversized),
            Err(FileProposalError::OverBound { .. })
        ));
        assert_eq!(
            digest_candidate_bytes(&[]),
            Err(FileProposalError::EmptyCandidate)
        );
    }

    #[test]
    fn task_file_proposal_commits_attempt_scoped_candidate_resource() {
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use std::sync::Arc;
        use std::time::Duration;
        use storage_core::{BlobPurpose, StoreError};
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
            WorkspaceBlobKeyProvider,
        };

        struct TestKeys([u8; 32]);
        impl WorkspaceBlobKeyProvider for TestKeys {
            fn current_key(
                &self,
                _workspace_id: &str,
                _purpose: BlobPurpose,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                Ok(WorkspaceBlobKey {
                    version: 1,
                    bytes: zeroize::Zeroizing::new(self.0),
                })
            }
            fn key_by_version(
                &self,
                workspace_id: &str,
                purpose: BlobPurpose,
                version: u32,
            ) -> Result<WorkspaceBlobKey, StoreError> {
                if version != 1 {
                    return Err(StoreError::Blob("unknown test key version".to_owned()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("temporary storage directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("restrict temp directory");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([42_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: Duration::from_secs(5),
            },
        )
        .expect("SQLite store opens");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-candidate-1".to_owned(),
                name: "Candidate workspace".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-workspace-candidate-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-candidate".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace created");

        let capture = CandidateCapture {
            attempt_id: "attempt-1".to_owned(),
            bytes: b"candidate body".to_vec(),
        };
        let committed = commit_attempt_candidate_resource(
            &store,
            "workspace-candidate-1",
            "principal-1",
            "runtime-local",
            "attempt-1",
            "resource-candidate-1",
            "revision-candidate-1",
            "request-candidate-1",
            "candidate.bin",
            &capture,
            "2026-11-29T00:00:00Z",
        )
        .expect("candidate Resource commits");
        assert_eq!(committed.resource_id, "resource-candidate-1");
        assert_eq!(committed.revision_id, "revision-candidate-1");
        assert_eq!(
            committed.content_digest,
            digest_candidate_bytes(b"candidate body").unwrap()
        );
        let record = store
            .get_resource_record("workspace-candidate-1", "resource-candidate-1")
            .expect("read")
            .expect("resource present");
        assert_eq!(
            record
                .provenance
                .get("created_by_attempt")
                .and_then(Value::as_str),
            Some("attempt-1")
        );
        assert_eq!(
            commit_attempt_candidate_resource(
                &store,
                "workspace-candidate-1",
                "principal-1",
                "runtime-local",
                "attempt-1",
                "resource-candidate-2",
                "revision-candidate-2",
                "request-candidate-2",
                "candidate.bin",
                &CandidateCapture {
                    attempt_id: "other-attempt".to_owned(),
                    bytes: b"x".to_vec(),
                },
                "2026-11-29T00:00:00Z",
            ),
            Err(FileProposalError::AttemptMismatch)
        );
    }
}
