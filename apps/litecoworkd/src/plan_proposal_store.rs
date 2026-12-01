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

    fn record_path(&self, workspace_id: &str, task_id: &str) -> Result<PathBuf, PlanProposalStoreError> {
        validate_identifier(workspace_id)?;
        validate_identifier(task_id)?;
        let key = format!("{workspace_id}\0{task_id}");
        Ok(self
            .directory
            .join(format!("{}.json", sha256_hex(key.as_bytes()))))
    }

    pub fn store(&self, proposal: &PendingPlanProposal) -> Result<(), PlanProposalStoreError> {
        if proposal.runtime_id != self.runtime_id
            || proposal.runtime_incarnation_id != self.runtime_incarnation_id
        {
            return Err(PlanProposalStoreError::IncarnationMismatch);
        }
        if proposal.steps.is_empty() || proposal.steps.len() > 100 {
            return Err(PlanProposalStoreError::InvalidRecord(
                "proposal step count is invalid".into(),
            ));
        }
        for step in &proposal.steps {
            if step.title.trim().is_empty() || step.objective.trim().is_empty() {
                return Err(PlanProposalStoreError::InvalidRecord(
                    "proposal step content is invalid".into(),
                ));
            }
        }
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
        if proposal.steps.is_empty() {
            return Ok(None);
        }
        Ok(Some(proposal))
    }

    pub fn remove(&self, workspace_id: &str, task_id: &str) -> Result<bool, PlanProposalStoreError> {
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
            }],
        }
    }

    #[test]
    fn plan_proposal_store_round_trips_current_proposal() {
        let directory = tempfile::tempdir().expect("temp");
        let store =
            RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
                .expect("open");
        store.store(&sample(1_000_000)).expect("store");
        let loaded = store
            .load_current("workspace", "task", 5_000)
            .expect("load")
            .expect("present");
        assert_eq!(loaded.steps.len(), 1);
        assert_eq!(loaded.steps[0].title, "Draft");
    }

    #[test]
    fn plan_proposal_store_hides_expired_and_missing_rows() {
        let directory = tempfile::tempdir().expect("temp");
        let store =
            RuntimeLocalPlanProposalStore::open(directory.path(), "runtime", "incarnation")
                .expect("open");
        assert!(store
            .load_current("workspace", "task", 5_000)
            .expect("missing")
            .is_none());
        store.store(&sample(2_000)).expect("store");
        assert!(store
            .load_current("workspace", "task", 5_000)
            .expect("expired")
            .is_none());
    }
}
