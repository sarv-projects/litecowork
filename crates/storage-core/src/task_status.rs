//! Typed Task lifecycle status and the control-command transition table
//! (Feature 015 T03).
//!
//! This module is the single Rust authority for the Task status vocabulary
//! stored as text in `tasks.status`. It reconciles the canonical Task
//! state machine in `docs/STATE-MACHINES.md`; it is not a second authority.
//! Unknown stored statuses fail closed with a typed error, never a default.

use serde::{Deserialize, Serialize};

/// Canonical Task lifecycle states (13), serialized SCREAMING_SNAKE_CASE to
/// match the stored text column.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Ready,
    Running,
    Verifying,
    Completed,
    Failed,
    Blocked,
    NeedsUser,
    Incomplete,
    WaitingUser,
    PauseRequested,
    Paused,
    CancelRequested,
    Cancelled,
}

impl TaskStatus {
    pub const ALL: [Self; 13] = [
        Self::Ready,
        Self::Running,
        Self::Verifying,
        Self::Completed,
        Self::Failed,
        Self::Blocked,
        Self::NeedsUser,
        Self::Incomplete,
        Self::WaitingUser,
        Self::PauseRequested,
        Self::Paused,
        Self::CancelRequested,
        Self::Cancelled,
    ];

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn as_storage_str(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::Running => "RUNNING",
            Self::Verifying => "VERIFYING",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Blocked => "BLOCKED",
            Self::NeedsUser => "NEEDS_USER",
            Self::Incomplete => "INCOMPLETE",
            Self::WaitingUser => "WAITING_USER",
            Self::PauseRequested => "PAUSE_REQUESTED",
            Self::Paused => "PAUSED",
            Self::CancelRequested => "CANCEL_REQUESTED",
            Self::Cancelled => "CANCELLED",
        }
    }

    /// Parse the stored text form. Unknown values are a typed error: callers
    /// must fail closed rather than guess a lifecycle state.
    pub fn from_storage_str(value: &str) -> Result<Self, UnknownTaskStatus> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_storage_str() == value)
            .ok_or_else(|| UnknownTaskStatus(value.to_owned()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnknownTaskStatus(pub String);

impl std::fmt::Display for UnknownTaskStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "unknown Task status: {}", self.0)
    }
}

impl std::error::Error for UnknownTaskStatus {}

/// Typed steering classes (canonical TASK-RUNTIME steering vocabulary).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SteeringClass {
    ChatOnly,
    TaskSpecChange,
    PlanHint,
    UrgentInterrupt,
    Cancel,
}

/// Owner control commands evaluated against the Task transition table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskControlCommand {
    RequestPause,
    ConfirmPaused,
    Resume,
    Steer(SteeringClass),
    RequestCancel,
    ConfirmCancelled,
}

impl TaskControlCommand {
    pub fn kind(self) -> &'static str {
        match self {
            Self::RequestPause => "REQUEST_PAUSE",
            Self::ConfirmPaused => "CONFIRM_PAUSED",
            Self::Resume => "RESUME",
            Self::Steer(SteeringClass::ChatOnly) => "STEER_CHAT_ONLY",
            Self::Steer(SteeringClass::TaskSpecChange) => "STEER_TASK_SPEC_CHANGE",
            Self::Steer(SteeringClass::PlanHint) => "STEER_PLAN_HINT",
            Self::Steer(SteeringClass::UrgentInterrupt) => "STEER_URGENT_INTERRUPT",
            Self::Steer(SteeringClass::Cancel) => "STEER_CANCEL",
            Self::RequestCancel => "REQUEST_CANCEL",
            Self::ConfirmCancelled => "CONFIRM_CANCELLED",
        }
    }

    pub const ALL: [Self; 10] = [
        Self::RequestPause,
        Self::ConfirmPaused,
        Self::Resume,
        Self::Steer(SteeringClass::ChatOnly),
        Self::Steer(SteeringClass::TaskSpecChange),
        Self::Steer(SteeringClass::PlanHint),
        Self::Steer(SteeringClass::UrgentInterrupt),
        Self::Steer(SteeringClass::Cancel),
        Self::RequestCancel,
        Self::ConfirmCancelled,
    ];
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskTransitionError {
    pub from: TaskStatus,
    pub command: TaskControlCommand,
}

impl std::fmt::Display for TaskTransitionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Task transition {} -> {} is not allowed",
            self.from.as_storage_str(),
            self.command.kind()
        )
    }
}

impl std::error::Error for TaskTransitionError {}

fn transition_error(
    from: TaskStatus,
    command: TaskControlCommand,
) -> Result<TaskStatus, TaskTransitionError> {
    Err(TaskTransitionError { from, command })
}

/// Exhaustive Task control transition table, reconciled with
/// `docs/STATE-MACHINES.md` ("Task"):
///
/// - pause: READY | RUNNING | WAITING_USER | BLOCKED | VERIFYING →
///   PAUSE_REQUESTED; PAUSE_REQUESTED → PAUSED only via ConfirmPaused
///   (quiescence + ResumePacket observed by the service, never faked here).
/// - resume: PAUSED → READY as the table default; the service restores the
///   ResumePacket's prior status via [`task_resume_restore`].
/// - steer: non-cancel classes never change status; the Cancel class is a
///   cancel request. Terminal states reject every control command.
/// - cancel: every nonterminal state (including PAUSE_REQUESTED and PAUSED)
///   → CANCEL_REQUESTED; only CANCEL_REQUESTED → CANCELLED via
///   ConfirmCancelled. There is deliberately no transition into RUNNING:
///   admission owns that edge, so VERIFYING can never reach RUNNING here.
pub fn task_transition(
    from: TaskStatus,
    command: &TaskControlCommand,
) -> Result<TaskStatus, TaskTransitionError> {
    match command {
        TaskControlCommand::RequestPause => match from {
            TaskStatus::Ready
            | TaskStatus::Running
            | TaskStatus::WaitingUser
            | TaskStatus::Blocked
            | TaskStatus::Verifying => Ok(TaskStatus::PauseRequested),
            _ => transition_error(from, *command),
        },
        TaskControlCommand::ConfirmPaused => match from {
            TaskStatus::PauseRequested => Ok(TaskStatus::Paused),
            _ => transition_error(from, *command),
        },
        TaskControlCommand::Resume => match from {
            TaskStatus::Paused => Ok(TaskStatus::Ready),
            _ => transition_error(from, *command),
        },
        TaskControlCommand::Steer(SteeringClass::Cancel) => match from {
            TaskStatus::Ready
            | TaskStatus::Running
            | TaskStatus::Verifying
            | TaskStatus::Blocked
            | TaskStatus::NeedsUser
            | TaskStatus::Incomplete
            | TaskStatus::WaitingUser
            | TaskStatus::PauseRequested
            | TaskStatus::Paused => Ok(TaskStatus::CancelRequested),
            _ => transition_error(from, *command),
        },
        TaskControlCommand::Steer(_) => match from {
            TaskStatus::Completed
            | TaskStatus::Failed
            | TaskStatus::Cancelled
            | TaskStatus::CancelRequested => transition_error(from, *command),
            _ => Ok(from),
        },
        TaskControlCommand::RequestCancel => match from {
            TaskStatus::Ready
            | TaskStatus::Running
            | TaskStatus::Verifying
            | TaskStatus::Blocked
            | TaskStatus::NeedsUser
            | TaskStatus::Incomplete
            | TaskStatus::WaitingUser
            | TaskStatus::PauseRequested
            | TaskStatus::Paused => Ok(TaskStatus::CancelRequested),
            _ => transition_error(from, *command),
        },
        TaskControlCommand::ConfirmCancelled => match from {
            TaskStatus::CancelRequested => Ok(TaskStatus::Cancelled),
            _ => transition_error(from, *command),
        },
    }
}

/// Validate a ResumePacket prior status as a legal resume target from PAUSED
/// (canonical: PAUSED → READY | WAITING_USER | BLOCKED | NEEDS_USER).
/// Anything else (including PAUSED itself and terminal states) is rejected so
/// a corrupt packet can never resurrect a Task into an illegal state.
pub fn task_resume_restore(prior: TaskStatus) -> Result<TaskStatus, TaskTransitionError> {
    match prior {
        TaskStatus::Ready
        | TaskStatus::WaitingUser
        | TaskStatus::Blocked
        | TaskStatus::NeedsUser => Ok(prior),
        _ => transition_error(
            TaskStatus::Paused,
            TaskControlCommand::Resume,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(from: TaskStatus, command: TaskControlCommand) -> Option<TaskStatus> {
        use TaskControlCommand as C;
        use TaskStatus as S;
        match (from, command) {
            (S::Ready | S::Running | S::WaitingUser | S::Blocked | S::Verifying, C::RequestPause) => {
                Some(S::PauseRequested)
            }
            (S::PauseRequested, C::ConfirmPaused) => Some(S::Paused),
            (S::Paused, C::Resume) => Some(S::Ready),
            (S::Ready | S::Running | S::Verifying | S::Blocked | S::NeedsUser | S::Incomplete | S::WaitingUser | S::PauseRequested | S::Paused, C::Steer(SteeringClass::Cancel)) => {
                Some(S::CancelRequested)
            }
            (
                S::Ready | S::Running | S::Verifying | S::Blocked | S::NeedsUser | S::Incomplete | S::WaitingUser | S::PauseRequested | S::Paused,
                C::Steer(_),
            ) => Some(from),
            (
                S::Ready | S::Running | S::WaitingUser | S::Blocked | S::Verifying | S::NeedsUser | S::Incomplete | S::PauseRequested | S::Paused,
                C::RequestCancel,
            ) => Some(S::CancelRequested),
            (S::CancelRequested, C::ConfirmCancelled) => Some(S::Cancelled),
            _ => None,
        }
    }

    #[test]
    fn exhaustive_table_matches_canonical_state_machine() {
        for from in TaskStatus::ALL {
            for command in TaskControlCommand::ALL {
                let want = expected(from, command);
                let got = task_transition(from, &command).ok();
                assert_eq!(got, want, "{from:?} + {command:?}");
            }
        }
    }

    #[test]
    fn paused_can_cancel_but_never_resume_directly_to_running() {
        assert_eq!(
            task_transition(TaskStatus::Paused, &TaskControlCommand::RequestCancel),
            Ok(TaskStatus::CancelRequested)
        );
        for from in TaskStatus::ALL {
            for command in TaskControlCommand::ALL {
                if let Ok(next) = task_transition(from, &command) {
                    assert!(
                        !(from == TaskStatus::Verifying && next == TaskStatus::Running),
                        "no VERIFYING -> RUNNING transition may exist"
                    );
                    assert!(
                        next != TaskStatus::Running || from == TaskStatus::Running,
                        "only RUNNING-on-RUNNING (steer) may yield RUNNING, got {from:?}+{command:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn resume_restore_accepts_only_canonical_prior_states() {
        for prior in [
            TaskStatus::Ready,
            TaskStatus::WaitingUser,
            TaskStatus::Blocked,
            TaskStatus::NeedsUser,
        ] {
            assert_eq!(task_resume_restore(prior), Ok(prior));
        }
        for prior in TaskStatus::ALL
            .into_iter()
            .filter(|s| !matches!(s, TaskStatus::Ready | TaskStatus::WaitingUser | TaskStatus::Blocked | TaskStatus::NeedsUser))
        {
            assert!(task_resume_restore(prior).is_err(), "{prior:?} must be rejected");
        }
    }

    #[test]
    fn storage_round_trip_and_unknown_fails_closed() {
        for status in TaskStatus::ALL {
            let text = status.as_storage_str();
            assert_eq!(TaskStatus::from_storage_str(text), Ok(status));
            let encoded = serde_json::to_string(&status).expect("serialize");
            let decoded: TaskStatus = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, status);
            assert_eq!(encoded, format!("\"{text}\""));
        }
        assert!(TaskStatus::from_storage_str("BOGUS").is_err());
        assert!(TaskStatus::from_storage_str("ready").is_err());
        assert!(TaskStatus::from_storage_str("").is_err());
    }

    #[test]
    fn terminal_states_reject_every_command() {
        for from in [TaskStatus::Completed, TaskStatus::Failed, TaskStatus::Cancelled] {
            assert!(from.is_terminal());
            for command in TaskControlCommand::ALL {
                assert!(task_transition(from, &command).is_err(), "{from:?}+{command:?}");
            }
        }
    }
}