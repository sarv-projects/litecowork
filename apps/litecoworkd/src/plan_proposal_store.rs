//! Runtime-local pending Task plan proposals (pre-Accept).
//!
//! A planning session may stage a parsed proposal here for owner review. The store
//! never invents steps, never writes PlanRevision/Step aggregates, and never grants
//! Attempt authority. Missing or expired rows project as an empty proposal.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

/// One proposed Step staged for owner Accept. Mirrors the Accept request shape.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingPlanProposalStep {
    pub title: String,
    pub objective: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    pub required_capabilities: Vec<serde_json::Value>,
    pub acceptance_criteria: Vec<serde_json::Value>,
}

/// Runtime-held proposal bound to one Task and planning session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingPlanProposal {
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub agent_session_id: String,
    pub task_spec_revision: u64,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
    pub steps: Vec<PendingPlanProposalStep>,
}

impl PendingPlanProposal {
    /// Stable identity for the exact staged proposal, including its producer,
    /// Task revision, Runtime incarnation and validity window.
    pub fn digest(&self) -> Result<String, PlanProposalStoreError> {
        let bytes = serde_json::to_vec(self).map_err(|_| {
            PlanProposalStoreError::InvalidRecord("proposal digest serialization failed".into())
        })?;
        Ok(format!("sha256:{}", sha256_hex(&bytes)))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanProposalStoreError {
    Io(String),
    InvalidRecord(String),
    IncarnationMismatch,
}

impl std::fmt::Display for PlanProposalStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) => write!(formatter, "{message}"),
            Self::InvalidRecord(message) => write!(formatter, "{message}"),
            Self::IncarnationMismatch => write!(formatter, "runtime incarnation mismatch"),
        }
    }
}

impl From<std::io::Error> for PlanProposalStoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn validate_identifier(value: &str) -> Result<(), PlanProposalStoreError> {
    if value.is_empty()
        || value.len() > 200
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(PlanProposalStoreError::InvalidRecord(
            "proposal identity is invalid".into(),
        ));
    }
    Ok(())
}

/// Incarnation-scoped directory of pending plan proposals.
pub struct RuntimeLocalPlanProposalStore {
    directory: PathBuf,
    runtime_id: String,
    runtime_incarnation_id: String,
}

impl RuntimeLocalPlanProposalStore {
    pub fn open(
        directory: impl AsRef<Path>,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Self, PlanProposalStoreError> {
        validate_identifier(runtime_id)?;
        validate_identifier(runtime_incarnation_id)?;
        let directory = directory.as_ref().to_path_buf();
        fs::create_dir_all(&directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            directory,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        })
    }

    fn record_path(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<PathBuf, PlanProposalStoreError> {
        validate_identifier(workspace_id)?;
        validate_identifier(task_id)?;
        let key = format!("{workspace_id}\0{task_id}");
        Ok(self
            .directory
            .join(format!("{}.json", sha256_hex(key.as_bytes()))))
    }

    // A malformed proposal must never look like a successful empty lookup.
    fn validate_review(proposal: &PendingPlanProposal) -> Result<(), PlanProposalStoreError> {
        if proposal.task_spec_revision == 0
            || proposal.agent_session_id.trim().is_empty()
            || proposal.steps.is_empty()
            || proposal.steps.len() > 100
        {
            return Err(PlanProposalStoreError::InvalidRecord(
                "invalid planning session, revision or step count".into(),
            ));
        }
        for step in &proposal.steps {
            if step.required_capabilities.len() > 32
                || step.acceptance_criteria.len() > 32
                || step.title.trim().is_empty()
                || step.title.chars().count() > 512
                || step.objective.trim().is_empty()
                || step.objective.chars().count() > 16_384
                || step
                    .logical_key
                    .as_ref()
                    .is_some_and(|key| key.chars().count() > 128)
                || step
                    .dependencies
                    .iter()
                    .any(|key| key.trim().is_empty() || key.chars().count() > 128)
            {
                return Err(PlanProposalStoreError::InvalidRecord(
                    "proposal step content is invalid".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn store(&self, proposal: &PendingPlanProposal) -> Result<(), PlanProposalStoreError> {
        if proposal.runtime_id != self.runtime_id
            || proposal.runtime_incarnation_id != self.runtime_incarnation_id
        {
            return Err(PlanProposalStoreError::IncarnationMismatch);
        }
        Self::validate_review(proposal)?;
        let path = self.record_path(&proposal.workspace_id, &proposal.task_id)?;
        let mut bytes = serde_json::to_vec(proposal).map_err(|_| {
            PlanProposalStoreError::InvalidRecord("proposal serialization failed".into())
        })?;
        bytes.push(b'\n');
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(&path)
            .map_err(|error| PlanProposalStoreError::Io(error.error.to_string()))?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    pub fn load_current(
        &self,
        workspace_id: &str,
        task_id: &str,
        now_ms: i64,
    ) -> Result<Option<PendingPlanProposal>, PlanProposalStoreError> {
        let path = self.record_path(workspace_id, task_id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(PlanProposalStoreError::Io(error.to_string())),
        };
        let proposal: PendingPlanProposal = serde_json::from_slice(&bytes).map_err(|_| {
            PlanProposalStoreError::InvalidRecord("proposal record is unreadable".into())
        })?;
        if proposal.workspace_id != workspace_id || proposal.task_id != task_id {
            return Err(PlanProposalStoreError::InvalidRecord(
                "proposal identity mismatch".into(),
            ));
        }
        if proposal.runtime_id != self.runtime_id
            || proposal.runtime_incarnation_id != self.runtime_incarnation_id
        {
            return Err(PlanProposalStoreError::IncarnationMismatch);
        }
        if now_ms < proposal.observed_at_ms || now_ms >= proposal.expires_at_ms {
            return Ok(None);
        }
        Self::validate_review(&proposal)?;
        Ok(Some(proposal))
    }

    pub fn remove(
        &self,
        workspace_id: &str,
        task_id: &str,
    ) -> Result<bool, PlanProposalStoreError> {
        let path = self.record_path(workspace_id, task_id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(PlanProposalStoreError::Io(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(expires_at_ms: i64) -> PendingPlanProposal {
        PendingPlanProposal {
            workspace_id: "workspace".to_owned(),
            task_id: "task".to_owned(),
            runtime_id: "runtime".to_owned(),
            runtime_incarnation_id: "incarnation".to_owned(),
            agent_session_id: "planner".to_owned(),
            task_spec_revision: 1,
            observed_at_ms: 1_000,
            expires_at_ms,
            steps: vec![PendingPlanProposalStep {
                title: "Draft".to_owned(),
                objective: "Write the draft".to_owned(),
                logical_key: Some("draft".to_owned()),
                dependencies: vec![],
                required_capabilities: vec![
                    serde_json::json!({"semantic_requirement":"Read", "operation_ids":[]}),
                ],
                acceptance_criteria: vec![
                    serde_json::json!({"criterion_id":"c","description":"Check","mandatory":true,"required_evidence":"VERIFIED"}),
                ],
            }],
        }
    }

    #[test]
    fn proposal_digest_is_stable_and_bound_to_producer_revision_and_content() {
        let proposal = sample(1_000_000);
        let digest = proposal.digest().expect("digest");
        assert!(digest.starts_with("sha256:"));
        assert_eq!(digest.len(), 71);
        assert_eq!(proposal.digest().expect("repeat digest"), digest);

        let mut changed_objective = proposal.clone();
        changed_objective.steps[0].objective.push_str(" updated");
        assert_ne!(changed_objective.digest().expect("changed digest"), digest);

        let mut changed_session = proposal.clone();
        changed_session.agent_session_id = "replacement-session".to_owned();
        assert_ne!(
            changed_session.digest().expect("changed session digest"),
            digest
        );

        let mut changed_revision = proposal;
        changed_revision.task_spec_revision += 1;
        assert_ne!(
            changed_revision.digest().expect("changed revision digest"),
            digest
        );
    }

    #[test]
    fn plan_proposal_store_round_trips_current_proposal() {
        let directory = tempfile::tempdir().expect("temp");
        let store = RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
            .expect("open");
        store.store(&sample(1_000_000)).expect("store");
        let loaded = store
            .load_current("workspace", "task", 5_000)
            .expect("load")
            .expect("present");
        assert_eq!(loaded, sample(1_000_000));
        assert_eq!(loaded.steps.len(), 1);
        assert_eq!(loaded.steps[0].title, "Draft");
    }

    #[test]
    fn plan_proposal_store_hides_expired_and_missing_rows() {
        let directory = tempfile::tempdir().expect("temp");
        let store = RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
            .expect("open");
        assert!(
            store
                .load_current("workspace", "task", 5_000)
                .expect("missing")
                .is_none()
        );
        store.store(&sample(2_000)).expect("store");
        assert!(
            store
                .load_current("workspace", "task", 5_000)
                .expect("expired")
                .is_none()
        );
    }

    #[test]
    fn plan_proposal_store_rejects_invalid_review_on_write_and_read() {
        let directory = tempfile::tempdir().expect("temp");
        let store = RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
            .expect("open");
        let path = store.record_path("workspace", "task").expect("path");
        for case in 0..7 {
            let mut proposal = sample(10_000);
            match case {
                0 => proposal.steps.clear(),
                1 => proposal.agent_session_id = " ".into(),
                2 => proposal.task_spec_revision = 0,
                3 => proposal.steps[0].title = "a".repeat(513),
                4 => proposal.steps[0].objective = "a".repeat(16_385),
                5 => proposal.steps[0].dependencies = vec![" ".into()],
                _ => proposal.steps[0].logical_key = Some("x".repeat(129)),
            }
            assert!(store.store(&proposal).is_err());
            std::fs::write(&path, serde_json::to_vec(&proposal).unwrap()).unwrap();
            assert!(store.load_current("workspace", "task", 5_000).is_err());
        }
    }
}
