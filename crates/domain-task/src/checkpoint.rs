//! Typed Task Checkpoint domain model.
//!
//! Defines pure domain types, invariant validation, monotonic sequence checks,
//! and status transitions for durable Task checkpoints. Persistence and restore
//! execution remain outside this crate.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const MAX_ID_BYTES: usize = 256;
const MAX_LABEL_BYTES: usize = 512;
const MAX_TIMESTAMP_BYTES: usize = 128;

/// Reason or lifecycle boundary that produced a [`TaskCheckpoint`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckpointKind {
    /// Captured automatically at a step execution boundary.
    AutomaticStep,
    /// Captured immediately before requesting human approval for a sensitive action.
    PreApproval,
    /// Captured explicitly at the Workspace owner's request.
    UserSnapshot,
    /// Captured before context or transcript compaction.
    PreCompaction,
}

impl CheckpointKind {
    /// Canonical `SCREAMING_SNAKE_CASE` wire representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::AutomaticStep => "AUTOMATIC_STEP",
            Self::PreApproval => "PRE_APPROVAL",
            Self::UserSnapshot => "USER_SNAPSHOT",
            Self::PreCompaction => "PRE_COMPACTION",
        }
    }
}

/// Lifecycle status of a [`TaskCheckpoint`].
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckpointStatus {
    /// Current live checkpoint eligible for restore or superseding.
    #[default]
    Active,
    /// Replaced by a newer checkpoint in the same Task sequence.
    Superseded,
    /// Task state was explicitly restored from this checkpoint.
    Restored,
    /// Terminal pruned state; checkpoint payload has been reclaimed.
    Pruned,
}

impl CheckpointStatus {
    /// Canonical `SCREAMING_SNAKE_CASE` wire representation.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Superseded => "SUPERSEDED",
            Self::Restored => "RESTORED",
            Self::Pruned => "PRUNED",
        }
    }

    /// Returns `true` if no further transitions are permitted from this status.
    pub const fn is_terminal(&self) -> bool {
        matches!(self, Self::Pruned)
    }

    /// Returns `true` when transitioning from `self` to `next` is valid.
    pub const fn allows(&self, next: Self) -> bool {
        use CheckpointStatus::*;
        matches!(
            (self, next),
            (Active, Superseded | Restored | Pruned)
                | (Superseded, Restored | Pruned)
                | (Restored, Superseded | Pruned)
        )
    }
}

/// Domain validation and transition errors for [`TaskCheckpoint`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckpointError {
    EmptyField(&'static str),
    FieldTooLong(&'static str),
    ControlCharacters(&'static str),
    InvalidSequenceNumber,
    InvalidPlanRevision,
    InvalidVersion,
    NonMonotonicSequence { previous: u64, next: u64 },
    MismatchedTaskScope,
    InvalidDigest(&'static str),
    InvalidTimestamp(&'static str),
    InvalidTransition { from: CheckpointStatus, to: CheckpointStatus },
    PrunedImmutable,
    VersionOverflow,
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyField(field) => write!(f, "checkpoint field '{field}' must not be empty"),
            Self::FieldTooLong(field) => write!(f, "checkpoint field '{field}' exceeds max length"),
            Self::ControlCharacters(field) => {
                write!(f, "checkpoint field '{field}' contains control characters")
            }
            Self::InvalidSequenceNumber => {
                write!(f, "checkpoint sequence_number must be at least 1")
            }
            Self::InvalidPlanRevision => write!(f, "checkpoint plan_revision must be at least 1"),
            Self::InvalidVersion => write!(f, "checkpoint version must be at least 1"),
            Self::NonMonotonicSequence { previous, next } => write!(
                f,
                "checkpoint sequence_number {next} must be strictly greater than previous {previous}"
            ),
            Self::MismatchedTaskScope => {
                write!(f, "checkpoints in a sequence must share task_id and workspace_id")
            }
            Self::InvalidDigest(field) => write!(
                f,
                "checkpoint field '{field}' must be formatted as sha256:<64 lowercase hex chars>"
            ),
            Self::InvalidTimestamp(field) => {
                write!(f, "checkpoint field '{field}' must be a valid RFC 3339 timestamp")
            }
            Self::InvalidTransition { from, to } => write!(
                f,
                "invalid checkpoint status transition from {} to {}",
                from.as_str(),
                to.as_str()
            ),
            Self::PrunedImmutable => write!(f, "pruned checkpoints are terminal and immutable"),
            Self::VersionOverflow => write!(f, "checkpoint version overflow"),
        }
    }
}

impl std::error::Error for CheckpointError {}

/// Durable Task checkpoint aggregate value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCheckpoint {
    pub checkpoint_id: String,
    pub task_id: String,
    pub workspace_id: String,
    /// Strictly positive, monotonically increasing per-Task sequence number.
    pub sequence_number: u64,
    pub kind: CheckpointKind,
    pub status: CheckpointStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_revision: Option<u64>,
    /// Optional `sha256:<64 lowercase hex>` digest of the captured checkpoint state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

impl TaskCheckpoint {
    /// Creates and validates a new [`CheckpointStatus::Active`] checkpoint at version 1.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        checkpoint_id: impl Into<String>,
        task_id: impl Into<String>,
        workspace_id: impl Into<String>,
        sequence_number: u64,
        kind: CheckpointKind,
        step_id: Option<String>,
        plan_revision: Option<u64>,
        state_digest: Option<String>,
        label: Option<String>,
        created_at: impl Into<String>,
    ) -> Result<Self, CheckpointError> {
        let created_at = created_at.into();
        let checkpoint = Self {
            checkpoint_id: checkpoint_id.into(),
            task_id: task_id.into(),
            workspace_id: workspace_id.into(),
            sequence_number,
            kind,
            status: CheckpointStatus::Active,
            step_id,
            plan_revision,
            state_digest,
            label,
            updated_at: created_at.clone(),
            created_at,
            version: 1,
        };
        checkpoint.validate()?;
        Ok(checkpoint)
    }

    /// Validates all domain invariants for this checkpoint.
    pub fn validate(&self) -> Result<(), CheckpointError> {
        validate_bounded_str("checkpoint_id", &self.checkpoint_id, MAX_ID_BYTES)?;
        validate_bounded_str("task_id", &self.task_id, MAX_ID_BYTES)?;
        validate_bounded_str("workspace_id", &self.workspace_id, MAX_ID_BYTES)?;

        if self.sequence_number == 0 {
            return Err(CheckpointError::InvalidSequenceNumber);
        }
        if self.version == 0 {
            return Err(CheckpointError::InvalidVersion);
        }
        if let Some(step_id) = self.step_id.as_deref() {
            validate_bounded_str("step_id", step_id, MAX_ID_BYTES)?;
        }
        if let Some(plan_revision) = self.plan_revision
            && plan_revision == 0
        {
            return Err(CheckpointError::InvalidPlanRevision);
        }
        if let Some(digest) = self.state_digest.as_deref()
            && !valid_sha256_digest(digest)
        {
            return Err(CheckpointError::InvalidDigest("state_digest"));
        }
        if let Some(label) = self.label.as_deref() {
            validate_bounded_str("label", label, MAX_LABEL_BYTES)?;
        }

        validate_timestamp("created_at", &self.created_at)?;
        validate_timestamp("updated_at", &self.updated_at)?;

        Ok(())
    }

    /// Verifies that `self` is a valid, strictly monotonic successor to `previous`
    /// within the same Task and Workspace.
    pub fn validate_follows(&self, previous: &Self) -> Result<(), CheckpointError> {
        previous.validate()?;
        self.validate()?;
        if self.task_id != previous.task_id || self.workspace_id != previous.workspace_id {
            return Err(CheckpointError::MismatchedTaskScope);
        }
        if self.sequence_number <= previous.sequence_number {
            return Err(CheckpointError::NonMonotonicSequence {
                previous: previous.sequence_number,
                next: self.sequence_number,
            });
        }
        Ok(())
    }

    /// Transitions checkpoint status, updating `updated_at` and incrementing `version`.
    pub fn transition(
        &self,
        next: CheckpointStatus,
        at: impl Into<String>,
    ) -> Result<Self, CheckpointError> {
        self.validate()?;
        if self.status.is_terminal() {
            return Err(CheckpointError::PrunedImmutable);
        }
        if !self.status.allows(next) {
            return Err(CheckpointError::InvalidTransition {
                from: self.status,
                to: next,
            });
        }
        let at = at.into();
        validate_timestamp("updated_at", &at)?;

        let mut updated = self.clone();
        updated.status = next;
        updated.updated_at = at;
        updated.version = self
            .version
            .checked_add(1)
            .ok_or(CheckpointError::VersionOverflow)?;
        updated.validate()?;
        Ok(updated)
    }

    /// Projects this checkpoint into a compact [`TaskCheckpointSummary`].
    pub fn summary(&self) -> TaskCheckpointSummary {
        TaskCheckpointSummary::from(self)
    }
}

/// Compact read-model summary of a [`TaskCheckpoint`].
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCheckpointSummary {
    pub checkpoint_id: String,
    pub task_id: String,
    pub sequence_number: u64,
    pub kind: CheckpointKind,
    pub status: CheckpointStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&TaskCheckpoint> for TaskCheckpointSummary {
    fn from(checkpoint: &TaskCheckpoint) -> Self {
        Self {
            checkpoint_id: checkpoint.checkpoint_id.clone(),
            task_id: checkpoint.task_id.clone(),
            sequence_number: checkpoint.sequence_number,
            kind: checkpoint.kind,
            status: checkpoint.status,
            step_id: checkpoint.step_id.clone(),
            state_digest: checkpoint.state_digest.clone(),
            label: checkpoint.label.clone(),
            created_at: checkpoint.created_at.clone(),
            updated_at: checkpoint.updated_at.clone(),
        }
    }
}

/// Validates an ordered slice of checkpoints for a single Task, ensuring every
/// record is valid and sequence numbers are strictly monotonically increasing.
pub fn validate_checkpoint_sequence(checkpoints: &[TaskCheckpoint]) -> Result<(), CheckpointError> {
    if let Some(first) = checkpoints.first() {
        first.validate()?;
    }
    for pair in checkpoints.windows(2) {
        pair[1].validate_follows(&pair[0])?;
    }
    Ok(())
}

fn validate_bounded_str(
    field: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), CheckpointError> {
    if value.trim().is_empty() {
        return Err(CheckpointError::EmptyField(field));
    }
    if value.len() > max_bytes {
        return Err(CheckpointError::FieldTooLong(field));
    }
    if value.chars().any(char::is_control) {
        return Err(CheckpointError::ControlCharacters(field));
    }
    Ok(())
}

fn validate_timestamp(field: &'static str, value: &str) -> Result<(), CheckpointError> {
    if value.trim().is_empty() || value.len() > MAX_TIMESTAMP_BYTES || value.chars().any(char::is_control) {
        return Err(CheckpointError::InvalidTimestamp(field));
    }
    OffsetDateTime::parse(value, &Rfc3339)
        .map(|_| ())
        .map_err(|_| CheckpointError::InvalidTimestamp(field))
}

fn valid_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_digest() -> String {
        format!("sha256:{}", "a".repeat(64))
    }

    fn sample_checkpoint(seq: u64) -> TaskCheckpoint {
        TaskCheckpoint::new(
            format!("ckpt-{seq}"),
            "task-1",
            "ws-1",
            seq,
            CheckpointKind::AutomaticStep,
            Some(format!("step-{seq}")),
            Some(1),
            Some(valid_digest()),
            Some(format!("Before step {seq}")),
            "2026-12-06T10:00:00Z",
        )
        .expect("valid sample checkpoint")
    }

    #[test]
    fn creation_and_summary_projection_succeed() {
        let ckpt = sample_checkpoint(1);
        assert_eq!(ckpt.status, CheckpointStatus::Active);
        assert_eq!(ckpt.version, 1);
        assert_eq!(ckpt.validate(), Ok(()));

        let summary = ckpt.summary();
        assert_eq!(summary.checkpoint_id, ckpt.checkpoint_id);
        assert_eq!(summary.task_id, ckpt.task_id);
        assert_eq!(summary.sequence_number, 1);
        assert_eq!(summary.kind, CheckpointKind::AutomaticStep);
        assert_eq!(summary.status, CheckpointStatus::Active);
        assert_eq!(summary.state_digest, ckpt.state_digest);
    }

    #[test]
    fn validation_rejects_empty_ids_zero_sequence_and_invalid_digests() {
        let mut empty_id = sample_checkpoint(1);
        empty_id.checkpoint_id = "   ".into();
        assert_eq!(
            empty_id.validate(),
            Err(CheckpointError::EmptyField("checkpoint_id"))
        );

        let mut empty_task = sample_checkpoint(1);
        empty_task.task_id = String::new();
        assert_eq!(
            empty_task.validate(),
            Err(CheckpointError::EmptyField("task_id"))
        );

        let mut empty_ws = sample_checkpoint(1);
        empty_ws.workspace_id = String::new();
        assert_eq!(
            empty_ws.validate(),
            Err(CheckpointError::EmptyField("workspace_id"))
        );

        let mut zero_seq = sample_checkpoint(1);
        zero_seq.sequence_number = 0;
        assert_eq!(zero_seq.validate(), Err(CheckpointError::InvalidSequenceNumber));

        for bad_digest in [
            "sha256:short",
            "md5:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &format!("sha256:{}", "A".repeat(64)),
            &format!("sha256:{}", "g".repeat(64)),
        ] {
            let mut ckpt = sample_checkpoint(1);
            ckpt.state_digest = Some(bad_digest.into());
            assert_eq!(
                ckpt.validate(),
                Err(CheckpointError::InvalidDigest("state_digest")),
                "expected invalid digest error for {bad_digest}"
            );
        }

        let mut bad_timestamp = sample_checkpoint(1);
        bad_timestamp.created_at = "not-a-timestamp".into();
        assert_eq!(
            bad_timestamp.validate(),
            Err(CheckpointError::InvalidTimestamp("created_at"))
        );
    }

    #[test]
    fn monotonic_sequence_validation_enforces_strict_ordering_and_scope() {
        let c1 = sample_checkpoint(1);
        let c2 = sample_checkpoint(2);
        let c3 = sample_checkpoint(5);
        assert_eq!(validate_checkpoint_sequence(&[c1.clone(), c2.clone(), c3]), Ok(()));

        // Duplicate sequence number fails.
        let duplicate = sample_checkpoint(2);
        assert_eq!(
            duplicate.validate_follows(&c2),
            Err(CheckpointError::NonMonotonicSequence {
                previous: 2,
                next: 2,
            })
        );

        // Decreasing sequence number fails.
        assert_eq!(
            c1.validate_follows(&c2),
            Err(CheckpointError::NonMonotonicSequence {
                previous: 2,
                next: 1,
            })
        );

        // Different task scope fails.
        let mut other_task = sample_checkpoint(3);
        other_task.task_id = "task-other".into();
        assert_eq!(
            other_task.validate_follows(&c2),
            Err(CheckpointError::MismatchedTaskScope)
        );
    }

    #[test]
    fn status_transitions_and_terminal_pruned_immutability() {
        let active = sample_checkpoint(1);

        let superseded = active
            .transition(CheckpointStatus::Superseded, "2026-12-06T10:01:00Z")
            .expect("Active -> Superseded");
        assert_eq!(superseded.status, CheckpointStatus::Superseded);
        assert_eq!(superseded.version, 2);

        let restored = superseded
            .transition(CheckpointStatus::Restored, "2026-12-06T10:02:00Z")
            .expect("Superseded -> Restored");
        assert_eq!(restored.status, CheckpointStatus::Restored);
        assert_eq!(restored.version, 3);

        // Cannot transition back to Active.
        assert_eq!(
            restored.transition(CheckpointStatus::Active, "2026-12-06T10:03:00Z"),
            Err(CheckpointError::InvalidTransition {
                from: CheckpointStatus::Restored,
                to: CheckpointStatus::Active,
            })
        );

        // Cannot self-transition.
        assert_eq!(
            active.transition(CheckpointStatus::Active, "2026-12-06T10:03:00Z"),
            Err(CheckpointError::InvalidTransition {
                from: CheckpointStatus::Active,
                to: CheckpointStatus::Active,
            })
        );

        // Pruned is terminal and immutable.
        let pruned = restored
            .transition(CheckpointStatus::Pruned, "2026-12-06T10:04:00Z")
            .expect("Restored -> Pruned");
        assert!(pruned.status.is_terminal());
        assert_eq!(pruned.version, 4);

        assert_eq!(
            pruned.transition(CheckpointStatus::Restored, "2026-12-06T10:05:00Z"),
            Err(CheckpointError::PrunedImmutable)
        );
    }

    #[test]
    fn serde_round_trip_for_all_kinds_statuses_and_records() {
        for (kind, wire) in [
            (CheckpointKind::AutomaticStep, "AUTOMATIC_STEP"),
            (CheckpointKind::PreApproval, "PRE_APPROVAL"),
            (CheckpointKind::UserSnapshot, "USER_SNAPSHOT"),
            (CheckpointKind::PreCompaction, "PRE_COMPACTION"),
        ] {
            assert_eq!(kind.as_str(), wire);
            let json = serde_json::to_string(&kind).expect("serialize kind");
            assert_eq!(json, format!("\"{wire}\""));
            let back: CheckpointKind = serde_json::from_str(&json).expect("deserialize kind");
            assert_eq!(back, kind);
        }

        for (status, wire) in [
            (CheckpointStatus::Active, "ACTIVE"),
            (CheckpointStatus::Superseded, "SUPERSEDED"),
            (CheckpointStatus::Restored, "RESTORED"),
            (CheckpointStatus::Pruned, "PRUNED"),
        ] {
            assert_eq!(status.as_str(), wire);
            let json = serde_json::to_string(&status).expect("serialize status");
            assert_eq!(json, format!("\"{wire}\""));
            let back: CheckpointStatus = serde_json::from_str(&json).expect("deserialize status");
            assert_eq!(back, status);
        }

        let ckpt = sample_checkpoint(4);
        let json = serde_json::to_string(&ckpt).expect("serialize checkpoint");
        let decoded: TaskCheckpoint = serde_json::from_str(&json).expect("deserialize checkpoint");
        assert_eq!(decoded, ckpt);

        let summary = ckpt.summary();
        let summary_json = serde_json::to_string(&summary).expect("serialize summary");
        let decoded_summary: TaskCheckpointSummary =
            serde_json::from_str(&summary_json).expect("deserialize summary");
        assert_eq!(decoded_summary, summary);
    }
}
