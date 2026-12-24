/// One Workspace this Runtime may host triggers for.
#[derive(Clone, Debug, PartialEq)]
pub struct TriggerHostWorkspace {
    pub workspace_id: String,
    pub current_instruction_revision: Option<u64>,
    pub default_agent_binding_id: Option<String>,
}

/// One persisted occurrence in an Automation's run history.
#[derive(Clone, Debug, PartialEq)]
pub struct OccurrencePageItem {
    pub occurrence_id: String,
    pub automation_id: String,
    pub automation_revision: u64,
    pub routine_id: String,
    pub routine_revision: u64,
    pub trigger_id: String,
    pub trigger_host_runtime_id: String,
    pub occurrence_key: String,
    pub version: u64,
    pub claim_epoch: u64,
    pub claim_expires_at: Option<String>,
    pub status: String,
    pub task_id: Option<String>,
    pub scheduled_for: Option<String>,
    pub covered_misfire_range: Option<serde_json::Value>,
    pub trigger_input_ref: Option<serde_json::Value>,
    pub trigger_payload_digest: Option<String>,
    pub blockers: Vec<serde_json::Value>,
    pub created_at: String,
    pub updated_at: String,
}

/// Parses one optional JSON column of a persisted row.
fn parse_json_column(value: Option<String>) -> Result<Option<serde_json::Value>, StoreError> {
    value
        .map(|text| {
            serde_json::from_str(&text).map_err(|error| {
                StoreError::Integrity(format!("stored JSON column is invalid: {error}"))
            })
        })
        .transpose()
}

/// The persisted facts a read-only health projection reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationHealthFacts {
    pub automation_id: String,
    pub workspace_id: String,
    pub current_revision: u64,
    pub status: String,
    pub version: u64,
    pub routine_id: String,
    pub routine_revision: u64,
    pub routine_current_revision: u64,
    pub routine_status: String,
    pub host_ready: bool,
    pub counts: domain_responsibility::OccurrenceCounts,
    pub nonterminal_occurrences: u32,
    /// The earliest persisted slot deadline, in Unix epoch milliseconds.
    pub next_occurrence_at: Option<i64>,
    /// The latest persisted cursor observation, in Unix epoch milliseconds.
    pub last_occurrence_at: Option<i64>,
    pub routine_tasks: Vec<RoutineTaskOutcome>,
}

/// Writes one AutomationOccurrence domain event inside the caller's transaction.
#[allow(clippy::too_many_arguments)]
fn write_occurrence_event(
    tx: &Transaction<'_>,
    workspace_id: &str,
    origin_runtime_id: &str,
    occurrence_id: &str,
    entity_revision: u64,
    state_blob: &BlobRef,
    event_type: &str,
    payload: &Value,
    recorded_at: &str,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) VALUES (?1, ?2, 1) ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![workspace_id, origin_runtime_id],
    )
    .map_err(map_database_error)?;
    let sequence: i64 = tx
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![workspace_id, origin_runtime_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let payload_bytes = canonical_json(payload)?;
    let payload_text = String::from_utf8(payload_bytes.clone())
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let state_ref = AggregateStateRef {
        blob: state_blob.clone(),
        entity_revision,
        record_schema_version: 1,
    };
    let state_text = String::from_utf8(canonical_json(&state_ref)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let event_id = format!("{origin_runtime_id}:occ:{occurrence_id}:{entity_revision}");
    tx.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, correlation_id, causation_id, schema_version, type, payload_json, aggregate_state_ref_json, recorded_at, payload_digest)
         VALUES (?1, ?2, 'AutomationOccurrence', ?3, ?4, ?5, ?6, ?7, ?8, NULL, 1, ?9, ?10, ?11, ?12, ?13)",
        params![
            event_id,
            workspace_id,
            occurrence_id,
            origin_runtime_id,
            sequence,
            to_sql_i64(entity_revision, "AutomationOccurrence revision")?,
            recorded_at,
            recorded_at,
            event_type,
            payload_text,
            state_text,
            recorded_at,
            digest(&payload_bytes),
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

/// Builds the executable schedule for a schedule trigger, or `None` when the
/// trigger is not a schedule.
pub fn schedule_trigger(trigger: &TriggerSpec) -> Option<ScheduleTrigger> {
    let TriggerDefinition::Schedule {
        recurrence_format,
        timezone,
        rrule_or_cron,
        misfire_policy,
        ambiguous_local_time,
        nonexistent_local_time,
        start_at,
        end_at,
        ..
    } = &trigger.trigger
    else {
        return None;
    };
    let start_at = start_at.as_deref().and_then(parse_instant);
    let end_at = end_at.as_deref().and_then(parse_instant);
    ScheduleTrigger::parse(
        *recurrence_format,
        timezone,
        rrule_or_cron,
        misfire_policy.clone(),
        *ambiguous_local_time,
        *nonexistent_local_time,
        start_at,
        end_at,
    )
    .ok()
}

/// The stable occurrence identity for a scheduled slot.
///
/// Test-only: the Automation host test module resolves occurrence keys here.
#[cfg(test)]
pub fn schedule_occurrence_key(
    trigger_id: &str,
    scheduled_epoch_ms: i64,
) -> Result<String, StoreError> {
    OccurrenceIdentity::Schedule {
        trigger_id: trigger_id.to_owned(),
        scheduled_epoch_ms,
    }
    .key()
    .map_err(|error| StoreError::Invalid(error.to_string()))
}

/// What one Task-outcome settlement pass did for one occurrence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskOutcomeSettlement {
    /// The occurrence reached a terminal status from its authoritative Task
    /// outcome, with the event and notification decision committed with it.
    Settled {
        occurrence_id: String,
        task_id: String,
        task_status: String,
        to: OccurrenceStatus,
        version: u64,
    },
    /// The Task is not terminal, so the occurrence stays `STARTED` and keeps
    /// holding its concurrency slot.
    Deferred {
        occurrence_id: String,
        task_id: String,
        task_status: String,
    },
    /// The settlement could not be decided; the occurrence stays `STARTED` and
    /// the reason is reported instead of being silently retried.
    Blocked {
        occurrence_id: String,
        reason: String,
    },
}

/// One `STARTED` occurrence read for Task-outcome settlement.
struct StartedReader {
    occurrence_id: String,
    automation_id: String,
    automation_revision: i64,
    routine_id: String,
    routine_revision: i64,
    trigger_id: String,
    trigger_host_runtime_id: String,
    occurrence_key: String,
    claim_epoch: u64,
    claim_expires_at: Option<String>,
    claim_expires_at_value: Value,
    version: u64,
    task_id: Option<String>,
    task_id_value: Value,
    trigger_input_ref: Value,
    trigger_payload_digest: Value,
    blockers_json: String,
    blockers_value: Value,
    scheduled_for: Option<String>,
    covered_misfire_range: Value,
    created_at: String,
}

impl StartedReader {
    /// Reads the settlement columns in the order they are selected.
    ///
    /// `trigger_payload_digest` and `trigger_input_ref_json` stay exactly as
    /// stored: the first is a digest string, the second is already JSON. A
    /// malformed JSON column is not repaired silently — the raw text stays in
    /// `blockers_json` and the projected value is `null`, so a snapshot never
    /// invents structure it did not read.
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            occurrence_id: row.get(0)?,
            automation_id: row.get(1)?,
            automation_revision: row.get(2)?,
            routine_id: row.get(3)?,
            routine_revision: row.get(4)?,
            trigger_id: row.get(5)?,
            trigger_host_runtime_id: row.get(6)?,
            occurrence_key: row.get(7)?,
            claim_epoch: from_row_u64(row, 8)?,
            claim_expires_at: row.get(9)?,
            claim_expires_at_value: json_column(row.get::<_, Option<String>>(9)?),
            version: from_row_u64(row, 10)?,
            task_id: row.get(11)?,
            task_id_value: json_column(row.get::<_, Option<String>>(11)?),
            trigger_input_ref: json_column(row.get::<_, Option<String>>(12)?),
            trigger_payload_digest: match row.get::<_, Option<String>>(13)? {
                Some(digest) => Value::String(digest),
                None => Value::Null,
            },
            blockers_json: json_text(row.get(14)?),
            blockers_value: json_column_from_value(row.get(14)?),
            covered_misfire_range: json_column(row.get::<_, Option<String>>(15)?),
            scheduled_for: row.get(16)?,
            created_at: row.get(17)?,
        })
    }
}

/// Reads a stored JSON column written as TEXT or, historically, as a BLOB.
fn json_text(raw: rusqlite::types::Value) -> String {
    match raw {
        rusqlite::types::Value::Text(text) => text,
        rusqlite::types::Value::Blob(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        rusqlite::types::Value::Null => String::new(),
        other => format!("{other:?}"),
    }
}

/// Projects a stored JSON column into a value, or `null` when unreadable.
fn json_column_from_value(raw: rusqlite::types::Value) -> Value {
    let text = json_text(raw);
    if text.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// Parses a stored JSON column, or `null` when it is absent or unreadable.
fn json_column(raw: Option<String>) -> Value {
    match raw {
        Some(text) => serde_json::from_str(&text).unwrap_or(Value::Null),
        None => Value::Null,
    }
}

/// The settlement window a host uses for one poll.
///
/// Test-only: no non-test build path constructs a `SettlementWindow` yet.
#[cfg(test)]
pub fn settlement_window(now: i64, grace_ms: i64) -> SettlementWindow {
    SettlementWindow { now, grace_ms }
}

/// A status token that an occurrence can hold.
pub fn occurrence_status_token(status: OccurrenceStatus) -> &'static str {
    status.as_str()
}
