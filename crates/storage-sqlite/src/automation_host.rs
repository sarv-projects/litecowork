//! Durable Automation trigger-host state: cursors, occurrences, and settlement.
//!
//! This module owns the storage side of the local trigger host. It reads the
//! Automation definition, resolves the pinned schedule trigger, and persists the
//! cursor that decides which slot is due next. It never creates a Task: the
//! ordinary Task admission path materializes an occurrence into a READY Task and
//! links them atomically.
//!
//! Guarantees enforced here:
//!
//! - A misfire is recorded as a bounded `SKIPPED` occurrence; it is never
//!   silently dropped.
//! - The `(automation_id, trigger_id, occurrence_key)` uniqueness constraint
//!   makes a repeated settlement a no-op instead of a second occurrence.
//! - A cursor only moves forward. A clock that moved backwards never rewinds a
//!   persisted deadline.

use super::routines::RoutineTaskOutcome;
use super::*;
use domain_responsibility::{
    AutomationCursor, AutomationExecutionPolicy, CoworkerRevisionRef, CursorFacts,
    NotificationOutcome, OccurrenceFacts, OccurrenceStatus, ScheduleTrigger, TriggerDefinition,
    TriggerSpec, decide_cursor, format_instant, parse_instant, settle_from_task_outcome,
};

// The Automation host test module resolves occurrence keys and settlement windows
// through these helpers; no non-test build path uses them.
#[cfg(test)]
use domain_responsibility::{OccurrenceIdentity, SettlementWindow};
use std::sync::mpsc;

/// The `automation_occurrences` columns read by `occurrence_for_slot`.
type OccurrenceSlotRow = (String, String, Option<String>, i64, Option<String>);

/// The `automation_cursors` columns read by `advance_cursor`.
type AutomationCursorRow = (
    u64,
    u64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    u64,
);

/// One Automation trigger that the local host currently owns.
#[derive(Clone, Debug, PartialEq)]
pub struct DueSchedule {
    pub workspace_id: String,
    pub automation_id: String,
    pub automation_revision: u64,
    pub automation_version: u64,
    pub automation_name: String,
    pub routine_id: String,
    pub routine_revision: u64,
    pub coworker_ref: Option<CoworkerRevisionRef>,
    pub trigger: TriggerSpec,
    pub execution_policy: AutomationExecutionPolicy,
    /// The persisted cursor, when the trigger already has one.
    pub cursor: Option<AutomationCursor>,
    pub schedule: ScheduleTrigger,
}

/// A recorded occurrence that was not materialized into a Task.
#[derive(Clone, Debug, PartialEq)]
pub struct SkippedOccurrence {
    pub occurrence_id: String,
    pub automation_id: String,
    pub trigger_id: String,
    pub occurrence_key: String,
    pub scheduled_for: String,
    pub reason: String,
    pub version: u64,
}

/// One already persisted occurrence for a logical trigger delivery.
#[derive(Clone, Debug, PartialEq)]
pub struct ExistingOccurrence {
    pub occurrence_id: String,
    pub status: OccurrenceStatus,
    pub task_id: Option<String>,
    pub version: u64,
    pub scheduled_for: Option<String>,
}

/// The persisted state of one local trigger host.
#[derive(Clone, Debug)]
pub struct AutomationHostContext {
    pub origin_runtime_id: String,
    pub recorded_at: String,
}

/// The storage adapter for the local Automation trigger host.
#[derive(Clone)]
pub struct SqliteAutomationHostStore {
    store: SqliteWorkspaceStore,
    context: AutomationHostContext,
}

include!("automation_host_parts/part01.rs");
include!("automation_host_parts/part02.rs");
