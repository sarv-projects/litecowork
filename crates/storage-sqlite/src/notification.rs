//! Owner-scoped reads of the canonical notification tables.
//!
//! Authority: [`docs/DATA-MODEL.md`](../../../docs/DATA-MODEL.md) "Notifications",
//! [`docs/API.md`](../../../docs/API.md) "User requests and notifications", and
//! the `Notification` / `NotificationPreference` OpenAPI components.
//!
//! The tables already exist in [`docs/schemas/sqlite-v1.sql`](../../../docs/schemas/sqlite-v1.sql);
//! this module adds no schema. Reads use [`require_read_access`] so an ARCHIVED
//! Workspace stays readable, while a caller who does not own it receives
//! `NOT_FOUND` rather than a distinction between "missing" and "archived".
//!
//! Keyset pagination is ascending on `(created_at, delivery_id)`. `created_at`
//! alone is not unique, so a page boundary that used only the timestamp could
//! repeat or skip a delivery whose timestamp ties with the last row.

use super::*;
use crate::workspace_access::{require_read_access, require_write_access};
use domain_responsibility::{
    AutomationExecutionPolicy, AutomationNotification, NotificationDecision, NotificationFacts,
    NotificationOutcome, QuietHours as DomainQuietHours, decide_notification, event_class_for,
};
use storage_core::{NotificationPreferenceRecord, NotificationRecord, QuietHours};

/// The OpenAPI `Limit` maximum is 200. The route asks for one extra row to
/// decide whether a `next_cursor` exists, so the storage port accepts 201.
const MAX_PAGE: usize = 201;

const DELIVERY_STATUSES: [&str; 6] = [
    "PENDING",
    "SENDING",
    "SENT",
    "FAILED",
    "AMBIGUOUS",
    "SUPPRESSED",
];

/// Terminal or retry outcome for a claimed `notification_deliveries` row (`A-27`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationDeliverySettlement {
    /// Transport acknowledged delivery.
    Sent { settled_at: String },
    /// Transient transport failure; reschedule for a later attempt.
    Retry {
        next_attempt_at: String,
        error_code: String,
    },
    /// Terminal delivery failure (exhausted retries or permanent transport rejection).
    Failed {
        settled_at: String,
        error_code: String,
    },
}

fn run<T: Send + 'static>(
    store: &SqliteWorkspaceStore,
    operation: impl FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let (send, recv) = mpsc::channel();
    store.execute_command(
        Command::Operation {
            operation: Box::new(move |connection| {
                let _ = send.send(operation(connection));
            }),
        },
        recv,
    )
}

fn invalid_identifier(value: &str, max_len: usize) -> bool {
    value.trim().is_empty() || value.len() > max_len || value.chars().any(char::is_control)
}

impl SqliteWorkspaceStore {
    /// Reads one owner-scoped page of delivery history.
    ///
    /// `status` is the exact persisted token. The cursor pair is all-or-nothing:
    /// a caller cannot resume from a timestamp alone, because that would be
    /// ambiguous when two deliveries share the same second.
    pub fn list_notification_deliveries(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        status: Option<&str>,
        after_created_at: Option<&str>,
        after_delivery_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NotificationRecord>, StoreError> {
        if !(1..=MAX_PAGE).contains(&limit)
            || invalid_identifier(owner_principal_id, 256)
            || invalid_identifier(workspace_id, 256)
            || status.is_some_and(|value| !DELIVERY_STATUSES.contains(&value))
            || after_created_at.is_some() != after_delivery_id.is_some()
            || after_created_at.is_some_and(|value| invalid_identifier(value, 64))
            || after_delivery_id.is_some_and(|value| invalid_identifier(value, 256))
        {
            return Err(StoreError::Invalid(
                "Notification page query is invalid".to_owned(),
            ));
        }
        let principal = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let status = status.map(str::to_owned);
        let after = after_created_at
            .zip(after_delivery_id)
            .map(|(created_at, delivery_id)| (created_at.to_owned(), delivery_id.to_owned()));
        run(self, move |connection| {
            require_read_access(connection, &workspace, &principal)?;
            let after_created_at = after.as_ref().map(|(created_at, _)| created_at);
            let after_delivery_id = after.as_ref().map(|(_, delivery_id)| delivery_id);
            let mut statement = connection
                .prepare(
                    "SELECT delivery_id, workspace_id, dedupe_key, source_event_id, \
                            channel_binding_id, attempt_runtime_id, attempt_host_epoch, status, \
                            attempt_count, next_attempt_at, last_error_code, created_at, settled_at \
                     FROM notification_deliveries \
                     WHERE workspace_id = ?1 \
                       AND (?2 IS NULL OR status = ?2) \
                       AND (?3 IS NULL OR created_at > ?3 \
                            OR (created_at = ?3 AND delivery_id > ?4)) \
                     ORDER BY created_at, delivery_id \
                     LIMIT ?5",
                )
                .map_err(map_database_error)?;
            let mut rows = statement
                .query(params![
                    workspace,
                    status,
                    after_created_at,
                    after_delivery_id,
                    limit as i64
                ])
                .map_err(map_database_error)?;
            let mut deliveries = Vec::new();
            while let Some(row) = rows.next().map_err(map_database_error)? {
                let attempt_host_epoch = row
                    .get::<_, Option<i64>>(6)
                    .map_err(map_database_error)?
                    .map(|value| {
                        u64::try_from(value).map_err(|_| {
                            StoreError::Integrity(
                                "notification delivery host epoch is not positive".to_owned(),
                            )
                        })
                    })
                    .transpose()?;
                let attempt_count = row
                    .get::<_, i64>(8)
                    .map_err(map_database_error)?
                    .try_into()
                    .map_err(|_| {
                        StoreError::Integrity(
                            "notification delivery attempt count is not positive".to_owned(),
                        )
                    })?;
                deliveries.push(NotificationRecord {
                    delivery_id: row.get(0).map_err(map_database_error)?,
                    workspace_id: row.get(1).map_err(map_database_error)?,
                    dedupe_key: row.get(2).map_err(map_database_error)?,
                    source_event_id: row.get(3).map_err(map_database_error)?,
                    channel_binding_id: row.get(4).map_err(map_database_error)?,
                    attempt_runtime_id: row.get(5).map_err(map_database_error)?,
                    attempt_host_epoch,
                    status: row.get(7).map_err(map_database_error)?,
                    attempt_count,
                    next_attempt_at: row.get(9).map_err(map_database_error)?,
                    last_error_code: row.get(10).map_err(map_database_error)?,
                    created_at: row.get(11).map_err(map_database_error)?,
                    settled_at: row.get(12).map_err(map_database_error)?,
                });
            }
            Ok(deliveries)
        })
    }

    /// Reads every persisted policy for one owner-scoped Workspace.
    ///
    /// No default row is invented: an event class with no persisted preference
    /// means the owner never configured one, and the notification service keeps
    /// its own documented default. Returning a synthetic row here would make the
    /// route disagree with the table.
    pub fn list_notification_preferences(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
    ) -> Result<Vec<NotificationPreferenceRecord>, StoreError> {
        if invalid_identifier(owner_principal_id, 256) || invalid_identifier(workspace_id, 256) {
            return Err(StoreError::Invalid(
                "Notification preference query is invalid".to_owned(),
            ));
        }
        let principal = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        run(self, move |connection| {
            require_read_access(connection, &workspace, &principal)?;
            let mut statement = connection
                .prepare(
                    "SELECT workspace_id, event_class, policy, preferred_channels_json, \
                            quiet_hours_json, version \
                     FROM notification_preferences \
                     WHERE workspace_id = ?1 \
                     ORDER BY event_class",
                )
                .map_err(map_database_error)?;
            let mut rows = statement
                .query(params![workspace])
                .map_err(map_database_error)?;
            let mut preferences = Vec::new();
            while let Some(row) = rows.next().map_err(map_database_error)? {
                let channels_json: String = row.get(3).map_err(map_database_error)?;
                let preferred_channels: Vec<String> = serde_json::from_str(&channels_json)
                    .map_err(|_| {
                        StoreError::Integrity(
                            "notification preference channels are unreadable".to_owned(),
                        )
                    })?;
                let quiet_hours = row
                    .get::<_, Option<String>>(4)
                    .map_err(map_database_error)?
                    .map(|value| {
                        serde_json::from_str::<QuietHours>(&value).map_err(|_| {
                            StoreError::Integrity(
                                "notification quiet hours are unreadable".to_owned(),
                            )
                        })
                    })
                    .transpose()?;
                let version = row
                    .get::<_, i64>(5)
                    .map_err(map_database_error)?
                    .try_into()
                    .map_err(|_| {
                        StoreError::Integrity(
                            "notification preference version is not positive".to_owned(),
                        )
                    })?;
                preferences.push(NotificationPreferenceRecord {
                    workspace_id: row.get(0).map_err(map_database_error)?,
                    event_class: row.get(1).map_err(map_database_error)?,
                    policy: row.get(2).map_err(map_database_error)?,
                    preferred_channels,
                    quiet_hours,
                    version,
                });
            }
            Ok(preferences)
        })
    }

    /// Records one local notification for a persisted Automation outcome.
    ///
    /// The domain decision layer owns the Automation policy, the Workspace class
    /// preference, the dedupe key, the local channel availability, and the quiet
    /// window. A suppressed outcome never becomes a delivery row, and a delivery row
    /// never claims that a Task completed: it only reports that a persisted outcome
    /// exists and that nobody consumed it yet.
    ///
    /// The caller must have written `source_event_id` in the same transaction, because
    /// the delivery row references the domain event that caused it.
    // Delivery facts are individual persisted columns; a refactor would pass a delivery value object.
    #[allow(clippy::too_many_arguments)]
    pub fn record_automation_outcome_delivery(
        &self,
        workspace_id: &str,
        automation_id: &str,
        source_event_id: &str,
        dedupe_key: &str,
        outcome: NotificationOutcome,
        now_epoch_ms: i64,
        recorded_at: &str,
        attempt_runtime_id: Option<&str>,
        attempt_host_epoch: Option<u64>,
    ) -> Result<Option<String>, StoreError> {
        if invalid_identifier(workspace_id, 256)
            || invalid_identifier(automation_id, 256)
            || invalid_identifier(source_event_id, 256)
            || dedupe_key.trim().is_empty()
            || dedupe_key.len() > 256
            || recorded_at.is_empty()
            || recorded_at.len() > 64
            || attempt_runtime_id.is_some() != attempt_host_epoch.is_some()
        {
            return Err(StoreError::Invalid(
                "Notification delivery request is invalid".to_owned(),
            ));
        }
        let workspace = workspace_id.to_owned();
        let automation = automation_id.to_owned();
        let source_event = source_event_id.to_owned();
        let dedupe = dedupe_key.to_owned();
        let recorded = recorded_at.to_owned();
        let runtime = attempt_runtime_id.map(str::to_owned);
        let epoch = attempt_host_epoch;
        run(self, move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let delivered = record_automation_outcome_delivery_in_transaction(
                &tx,
                &workspace,
                &automation,
                &source_event,
                &dedupe,
                outcome,
                now_epoch_ms,
                &recorded,
                runtime.as_deref(),
                epoch,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(delivered)
        })
    }

    /// Atomically claims due `PENDING` notification deliveries (plus stale `SENDING` rows
    /// left behind by a prior runtime epoch) for the local delivery worker (`A-27`).
    pub fn claim_due_notification_deliveries(
        &self,
        runtime_id: &str,
        host_epoch: u64,
        now_rfc3339: &str,
        limit: usize,
    ) -> Result<Vec<NotificationRecord>, StoreError> {
        if invalid_identifier(runtime_id, 256)
            || host_epoch == 0
            || now_rfc3339.trim().is_empty()
            || now_rfc3339.len() > 64
            || limit == 0
            || limit > MAX_PAGE
        {
            return Err(StoreError::Invalid(
                "Notification delivery claim parameters are invalid".to_owned(),
            ));
        }
        let runtime = runtime_id.to_owned();
        let now = now_rfc3339.to_owned();
        let epoch_sql = to_sql_i64(host_epoch, "Notification host epoch")?;
        run(self, move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let mut candidate_ids: Vec<String> = Vec::new();
            {
                let mut statement = tx
                    .prepare(
                        "SELECT delivery_id
                         FROM notification_deliveries
                         WHERE (status = 'PENDING' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))
                            OR (status = 'SENDING' AND (attempt_runtime_id IS NULL OR attempt_runtime_id != ?2 OR attempt_host_epoch IS NULL OR attempt_host_epoch < ?3))
                         ORDER BY created_at, delivery_id
                         LIMIT ?4",
                    )
                    .map_err(map_database_error)?;
                let mut rows = statement
                    .query(params![now, runtime, epoch_sql, limit as i64])
                    .map_err(map_database_error)?;
                while let Some(row) = rows.next().map_err(map_database_error)? {
                    candidate_ids.push(row.get(0).map_err(map_database_error)?);
                }
            }
            let mut claimed = Vec::with_capacity(candidate_ids.len());
            for delivery_id in &candidate_ids {
                let updated = tx
                    .execute(
                        "UPDATE notification_deliveries
                         SET status = 'SENDING',
                             attempt_runtime_id = ?2,
                             attempt_host_epoch = ?3,
                             attempt_count = attempt_count + 1
                         WHERE delivery_id = ?1",
                        params![delivery_id, runtime, epoch_sql],
                    )
                    .map_err(map_database_error)?;
                if updated == 1 {
                    let record = tx
                        .query_row(
                            "SELECT delivery_id, workspace_id, dedupe_key, source_event_id,
                                    channel_binding_id, attempt_runtime_id, attempt_host_epoch,
                                    status, attempt_count, next_attempt_at, last_error_code,
                                    created_at, settled_at
                             FROM notification_deliveries
                             WHERE delivery_id = ?1",
                            params![delivery_id],
                            |row| {
                                Ok((
                                    row.get::<_, String>(0)?,
                                    row.get::<_, String>(1)?,
                                    row.get::<_, String>(2)?,
                                    row.get::<_, String>(3)?,
                                    row.get::<_, Option<String>>(4)?,
                                    row.get::<_, Option<String>>(5)?,
                                    row.get::<_, Option<i64>>(6)?,
                                    row.get::<_, String>(7)?,
                                    row.get::<_, i64>(8)?,
                                    row.get::<_, Option<String>>(9)?,
                                    row.get::<_, Option<String>>(10)?,
                                    row.get::<_, String>(11)?,
                                    row.get::<_, Option<String>>(12)?,
                                ))
                            },
                        )
                        .map_err(map_database_error)?;
                    claimed.push(NotificationRecord {
                        delivery_id: record.0,
                        workspace_id: record.1,
                        dedupe_key: record.2,
                        source_event_id: record.3,
                        channel_binding_id: record.4,
                        attempt_runtime_id: record.5,
                        attempt_host_epoch: record
                            .6
                            .map(|value| from_sql_i64(value, "Notification host epoch"))
                            .transpose()?,
                        status: record.7,
                        attempt_count: u32::try_from(from_sql_i64(
                            record.8,
                            "Notification attempt count",
                        )?)
                        .map_err(|_| {
                            StoreError::Integrity(
                                "Notification attempt count exceeds u32".to_owned(),
                            )
                        })?,
                        next_attempt_at: record.9,
                        last_error_code: record.10,
                        created_at: record.11,
                        settled_at: record.12,
                    });
                }
            }
            tx.commit().map_err(map_database_error)?;
            Ok(claimed)
        })
    }

    /// Settles a claimed `SENDING` notification delivery with runtime+epoch fencing (`A-27`).
    /// Returns `Ok(true)` if the fenced row was updated, or `Ok(false)` if fencing failed.
    pub fn settle_notification_delivery(
        &self,
        delivery_id: &str,
        runtime_id: &str,
        host_epoch: u64,
        settlement: NotificationDeliverySettlement,
    ) -> Result<bool, StoreError> {
        if invalid_identifier(delivery_id, 256)
            || invalid_identifier(runtime_id, 256)
            || host_epoch == 0
        {
            return Err(StoreError::Invalid(
                "Notification settlement parameters are invalid".to_owned(),
            ));
        }
        let id = delivery_id.to_owned();
        let runtime = runtime_id.to_owned();
        let epoch_sql = to_sql_i64(host_epoch, "Notification host epoch")?;
        run(self, move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            let updated = match settlement {
                NotificationDeliverySettlement::Sent { settled_at } => tx.execute(
                    "UPDATE notification_deliveries
                     SET status = 'SENT', settled_at = ?4, last_error_code = NULL, next_attempt_at = NULL
                     WHERE delivery_id = ?1 AND status = 'SENDING'
                       AND attempt_runtime_id = ?2 AND attempt_host_epoch = ?3",
                    params![id, runtime, epoch_sql, settled_at],
                ),
                NotificationDeliverySettlement::Retry {
                    next_attempt_at,
                    error_code,
                } => tx.execute(
                    "UPDATE notification_deliveries
                     SET status = 'PENDING', next_attempt_at = ?4, last_error_code = ?5
                     WHERE delivery_id = ?1 AND status = 'SENDING'
                       AND attempt_runtime_id = ?2 AND attempt_host_epoch = ?3",
                    params![id, runtime, epoch_sql, next_attempt_at, error_code],
                ),
                NotificationDeliverySettlement::Failed {
                    settled_at,
                    error_code,
                } => tx.execute(
                    "UPDATE notification_deliveries
                     SET status = 'FAILED', settled_at = ?4, last_error_code = ?5, next_attempt_at = NULL
                     WHERE delivery_id = ?1 AND status = 'SENDING'
                       AND attempt_runtime_id = ?2 AND attempt_host_epoch = ?3",
                    params![id, runtime, epoch_sql, settled_at, error_code],
                ),
            }
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(updated == 1)
        })
    }

    /// Writes one versioned event-class policy and its
    /// `notification.preference.changed.v1` event atomically.
    ///
    /// `expected_version` is `0` for the first write. A replay with the same
    /// `Idempotency-Key` and the same canonical request returns the committed
    /// record; reusing the key for a different request is
    /// [`StoreError::IdempotencyConflict`]. A different version is
    /// [`StoreError::Conflict`]. An ARCHIVED Workspace is refused with
    /// `WORKSPACE_ARCHIVED`, because this is a domain mutation.
    // Preference facts are individual persisted columns; a refactor would pass a preference value object.
    #[allow(clippy::too_many_arguments)]
    pub fn set_notification_preference(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        event_class: &str,
        policy: &str,
        preferred_channels: &[String],
        quiet_hours: Option<&QuietHours>,
        expected_version: u64,
        request_id: &str,
        context: &NotificationEventContext,
    ) -> Result<NotificationPreferenceRecord, StoreError> {
        if invalid_identifier(owner_principal_id, 256)
            || invalid_identifier(workspace_id, 256)
            || invalid_identifier(event_class, 128)
            || !NOTIFICATION_POLICIES.contains(&policy)
            || preferred_channels.len() > 64
            || preferred_channels
                .iter()
                .any(|channel| invalid_identifier(channel, 256))
            || quiet_hours.is_some_and(|quiet| !valid_quiet_hours(quiet))
            || request_id.is_empty()
            || request_id.len() > 200
            || context.event_id.is_empty()
            || context.origin_runtime_id.is_empty()
            || context.correlation_id.is_empty()
            || context.recorded_at.is_empty()
        {
            return Err(StoreError::Invalid(
                "Notification preference request is invalid".to_owned(),
            ));
        }
        let version = expected_version.checked_add(1).ok_or_else(|| {
            StoreError::Invalid("Notification preference version overflowed".to_owned())
        })?;
        let record = NotificationPreferenceRecord {
            workspace_id: workspace_id.to_owned(),
            event_class: event_class.to_owned(),
            policy: policy.to_owned(),
            preferred_channels: preferred_channels.to_vec(),
            quiet_hours: quiet_hours.cloned(),
            version,
        };
        let state_bytes = canonical_json(&record)?;
        let blob = self.inner.blobs.put(
            workspace_id,
            BlobPurpose::AggregateState,
            &state_bytes,
            NOTIFICATION_PREFERENCE_MEDIA_TYPE,
        )?;
        if blob.size_bytes != state_bytes.len() as u64
            || self
                .inner
                .blobs
                .get(workspace_id, BlobPurpose::AggregateState, &blob)?
                != state_bytes
        {
            return Err(StoreError::Integrity(
                "notification preference aggregate state failed BlobStore verification".to_owned(),
            ));
        }
        let fingerprint = digest(&canonical_json(&json!({
            "workspace_id": workspace_id,
            "event_class": event_class,
            "policy": policy,
            "preferred_channels": preferred_channels,
            "quiet_hours": quiet_hours,
            "expected_version": expected_version,
        }))?);
        let principal = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let event_class = event_class.to_owned();
        let request_id = request_id.to_owned();
        let context = context.clone();
        run(self, move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            require_write_access(&tx, &workspace, &principal)?;
            if let Some(prior) = preference_receipt(
                &tx,
                &principal,
                &request_id,
                &fingerprint,
                &workspace,
                &event_class,
            )? {
                return Ok(prior);
            }
            let current: Option<i64> = tx
                .query_row(
                    "SELECT version FROM notification_preferences \
                     WHERE workspace_id = ?1 AND event_class = ?2",
                    params![workspace, event_class],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            let current = current.unwrap_or(0);
            if u64::try_from(current).ok() != Some(expected_version) {
                return Err(StoreError::Conflict {
                    expected: Some(expected_version),
                    actual: u64::try_from(current).ok(),
                });
            }
            let channels_json = encode(&record.preferred_channels)?;
            let quiet_hours_json = record.quiet_hours.as_ref().map(encode).transpose()?;
            tx.execute(
                "INSERT INTO notification_preferences(workspace_id, event_class, policy, \
                     preferred_channels_json, quiet_hours_json, version) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(workspace_id, event_class) DO UPDATE SET \
                     policy = excluded.policy, \
                     preferred_channels_json = excluded.preferred_channels_json, \
                     quiet_hours_json = excluded.quiet_hours_json, \
                     version = excluded.version",
                params![
                    workspace,
                    event_class,
                    record.policy,
                    channels_json,
                    quiet_hours_json,
                    i64::try_from(version).map_err(|_| StoreError::Integrity(
                        "notification preference version does not fit SQLite".to_owned()
                    ))?
                ],
            )
            .map_err(map_database_error)?;
            write_preference_event(&tx, &workspace, &context, &record, blob)?;
            let response = encode(&record)?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id, request_id, request_digest, \
                     response_json, response_digest, created_at, expires_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
                params![
                    principal,
                    request_id,
                    fingerprint,
                    response,
                    digest(response.as_bytes()),
                    context.recorded_at
                ],
            )
            .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }
}

/// Event context supplied by the Operator caller.
///
/// Kept separate from the domain service context so the storage port does not
/// depend on a feature crate's private event shape.
#[derive(Clone, Debug)]
pub struct NotificationEventContext {
    pub event_id: String,
    pub origin_runtime_id: String,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    pub causation_id: Option<String>,
    pub recorded_at: String,
}

fn preference_receipt(
    tx: &Transaction<'_>,
    owner: &str,
    request_id: &str,
    fingerprint: &str,
    workspace: &str,
    event_class: &str,
) -> Result<Option<NotificationPreferenceRecord>, StoreError> {
    let prior: Option<(String, Option<String>, Option<String>)> = tx
        .query_row(
            "SELECT request_digest, response_json, response_digest FROM request_dedup \
             WHERE principal_id = ?1 AND request_id = ?2",
            params![owner, request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((actual, response, response_digest)) = prior else {
        return Ok(None);
    };
    if actual != fingerprint {
        return Err(StoreError::IdempotencyConflict);
    }
    let response = response.ok_or_else(|| {
        StoreError::Integrity("notification preference receipt has no response".to_owned())
    })?;
    if response_digest.as_deref() != Some(digest(response.as_bytes()).as_str()) {
        return Err(StoreError::Integrity(
            "notification preference receipt digest does not match its response".to_owned(),
        ));
    }
    let preference: NotificationPreferenceRecord =
        serde_json::from_str(&response).map_err(|_| {
            StoreError::Integrity(
                "notification preference receipt response is unreadable".to_owned(),
            )
        })?;
    if preference.workspace_id != workspace || preference.event_class != event_class {
        return Err(StoreError::Integrity(
            "notification preference receipt belongs to another aggregate".to_owned(),
        ));
    }
    Ok(Some(preference))
}

fn write_preference_event(
    tx: &Transaction<'_>,
    workspace: &str,
    context: &NotificationEventContext,
    record: &NotificationPreferenceRecord,
    blob: BlobRef,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO workspace_origin_sequences(workspace_id, origin_runtime_id, last_sequence) \
         VALUES (?1, ?2, 1) \
         ON CONFLICT(workspace_id, origin_runtime_id) DO UPDATE SET last_sequence = last_sequence + 1",
        params![workspace, context.origin_runtime_id],
    )
    .map_err(map_database_error)?;
    let sequence: i64 = tx
        .query_row(
            "SELECT last_sequence FROM workspace_origin_sequences \
             WHERE workspace_id = ?1 AND origin_runtime_id = ?2",
            params![workspace, context.origin_runtime_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let payload = json!({
        "workspace_id": record.workspace_id,
        "event_class": record.event_class,
        "policy": record.policy,
        "preferred_channels": record.preferred_channels,
        "aggregate_version": record.version,
    });
    let payload_json = encode(&payload)?;
    let state_ref = AggregateStateRef {
        blob,
        entity_revision: record.version,
        record_schema_version: 1,
    };
    tx.execute(
        "INSERT INTO domain_events(event_id, workspace_id, entity_type, entity_id, \
             origin_runtime_id, origin_sequence, entity_revision, hlc_timestamp, \
             correlation_id, causation_id, schema_version, type, payload_json, \
             aggregate_state_ref_json, recorded_at, payload_digest) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12, ?13, ?14, ?15)",
        params![
            context.event_id,
            workspace,
            "NotificationPreference",
            record.event_class,
            context.origin_runtime_id,
            sequence,
            i64::try_from(record.version).map_err(|_| StoreError::Integrity(
                "notification preference event revision does not fit SQLite".to_owned()
            ))?,
            context.hlc_timestamp,
            context.correlation_id,
            context.causation_id,
            NOTIFICATION_PREFERENCE_EVENT_TYPE,
            payload_json,
            encode(&state_ref)?,
            context.recorded_at,
            digest(payload_json.as_bytes()),
        ],
    )
    .map_err(map_database_error)?;
    Ok(())
}

const NOTIFICATION_POLICIES: [&str; 5] = [
    "ALWAYS",
    "ON_SUCCESS",
    "ON_FAILURE",
    "ON_CONDITION",
    "SILENT",
];

const NOTIFICATION_PREFERENCE_MEDIA_TYPE: &str =
    "application/vnd.litecow.notification-preference+json";

const NOTIFICATION_PREFERENCE_EVENT_TYPE: &str = "notification.preference.changed.v1";

const WEEKDAYS: [&str; 7] = [
    "MONDAY",
    "TUESDAY",
    "WEDNESDAY",
    "THURSDAY",
    "FRIDAY",
    "SATURDAY",
    "SUNDAY",
];

fn valid_quiet_hours(quiet: &QuietHours) -> bool {
    let mut seen = std::collections::HashSet::new();
    !quiet.timezone.trim().is_empty()
        && quiet.timezone.len() <= 64
        && !quiet.timezone.chars().any(char::is_control)
        && !quiet.weekdays.is_empty()
        && quiet.weekdays.len() <= WEEKDAYS.len()
        && quiet
            .weekdays
            .iter()
            .all(|day| WEEKDAYS.contains(&day.as_str()) && seen.insert(day))
        && valid_local_time(&quiet.start_local_time)
        && valid_local_time(&quiet.end_local_time)
}

fn valid_local_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    value.is_ascii()
        && bytes.len() == 5
        && bytes[2] == b':'
        && bytes[1].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && value[0..2].parse::<u8>().is_ok_and(|hour| hour < 24)
        && value[3..5].parse::<u8>().is_ok_and(|minute| minute < 60)
}

fn encode<T: serde::Serialize>(value: &T) -> Result<String, StoreError> {
    let bytes = canonical_json(value)?;
    String::from_utf8(bytes)
        .map_err(|_| StoreError::Integrity("notification preference is not UTF-8".to_owned()))
}

/// The transaction-scoped body of [`SqliteWorkspaceStore::record_automation_outcome_delivery`].
#[allow(clippy::too_many_arguments)]
pub(super) fn record_automation_outcome_delivery_in_transaction(
    tx: &Transaction<'_>,
    workspace_id: &str,
    automation_id: &str,
    source_event_id: &str,
    dedupe_key: &str,
    outcome: NotificationOutcome,
    now_epoch_ms: i64,
    recorded_at: &str,
    attempt_runtime_id: Option<&str>,
    attempt_host_epoch: Option<u64>,
) -> Result<Option<String>, StoreError> {
    let class = event_class_for(outcome);
    // The Automation's own notification policy is the governing rule.
    let policy_json: Option<String> = tx
        .query_row(
            "SELECT ar.execution_policy_json
             FROM automations a
             JOIN automation_revisions ar
               ON ar.workspace_id = a.workspace_id
              AND ar.automation_id = a.automation_id
              AND ar.revision = a.current_revision
             WHERE a.workspace_id = ?1 AND a.automation_id = ?2",
            params![workspace_id, automation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(policy_json) = policy_json else {
        return Ok(None);
    };
    let execution_policy: AutomationExecutionPolicy =
        serde_json::from_str(&policy_json).map_err(|error| {
            StoreError::Integrity(format!(
                "stored Automation execution policy is invalid: {error}"
            ))
        })?;

    // The Workspace class preference may silence the class outright and declare preferred channels (`A-28`).
    let preference: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT policy, preferred_channels_json, quiet_hours_json FROM notification_preferences
             WHERE workspace_id = ?1 AND event_class = ?2",
            params![workspace_id, class.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let workspace_policy = match preference.as_ref() {
        Some((policy, _, _)) => Some(
            serde_json::from_value::<AutomationNotification>(json!(policy)).map_err(|error| {
                StoreError::Integrity(format!(
                    "stored notification preference policy is invalid: {error}"
                ))
            })?,
        ),
        None => None,
    };
    let preferred_channels: Vec<String> = match preference.as_ref() {
        Some((_, channels_json, _)) => {
            serde_json::from_str::<Vec<String>>(channels_json).unwrap_or_default()
        }
        None => Vec::new(),
    };
    // An unparsable quiet window fails closed: the delivery is suppressed instead of
    // being delivered outside the window the owner configured.
    let quiet_hours = match preference.as_ref().and_then(|(_, _, quiet)| quiet.as_ref()) {
        Some(quiet) => {
            let value: Value = serde_json::from_str(quiet).map_err(|error| {
                StoreError::Integrity(format!(
                    "stored notification quiet hours are invalid: {error}"
                ))
            })?;
            match DomainQuietHours::parse(&value) {
                Ok(parsed) => Some(parsed),
                Err(_) => return Ok(None),
            }
        }
        None => None,
    };

    let already_delivered: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM notification_deliveries WHERE workspace_id = ?1 AND dedupe_key = ?2)",
            params![workspace_id, dedupe_key],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;

    // Resolve channel binding honoring `preferred_channels` priority (`A-28`).
    let mut active_bindings: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT channel_binding_id, provider_ref FROM channel_bindings
                 WHERE workspace_id = ?1 AND status = 'ACTIVE'
                 ORDER BY channel_binding_id",
            )
            .map_err(map_database_error)?;
        let mut rows = stmt.query(params![workspace_id]).map_err(map_database_error)?;
        while let Some(row) = rows.next().map_err(map_database_error)? {
            active_bindings.push((
                row.get::<_, String>(0).map_err(map_database_error)?,
                row.get::<_, String>(1).map_err(map_database_error)?,
            ));
        }
    }
    let has_active_runtime: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_workspace_bindings
             WHERE workspace_id = ?1 AND status = 'ACTIVE')",
            params![workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    let mut channel_binding_id: Option<String> = None;
    let mut matched_local_runtime = false;
    for preferred in &preferred_channels {
        let needle = preferred.trim();
        if needle.is_empty() {
            continue;
        }
        if let Some((binding_id, _)) = active_bindings.iter().find(|(id, provider)| {
            id.eq_ignore_ascii_case(needle) || provider.eq_ignore_ascii_case(needle)
        }) {
            channel_binding_id = Some(binding_id.clone());
            break;
        }
        if matches!(
            needle.to_ascii_lowercase().as_str(),
            "local" | "desktop" | "in_app" | "local.desktop"
        ) {
            if let Some((binding_id, _)) = active_bindings
                .iter()
                .find(|(_, provider)| provider.eq_ignore_ascii_case("local.desktop"))
            {
                channel_binding_id = Some(binding_id.clone());
                break;
            }
            if has_active_runtime {
                matched_local_runtime = true;
                break;
            }
        }
    }
    if channel_binding_id.is_none() && !matched_local_runtime {
        channel_binding_id = active_bindings.first().map(|(id, _)| id.clone());
    }
    let has_local_channel = channel_binding_id.is_some() || has_active_runtime;

    let facts = NotificationFacts {
        automation_policy: execution_policy.notification_policy,
        workspace_policy,
        outcome,
        dedupe_key,
        quiet_hours: quiet_hours.as_ref(),
        now_epoch_ms,
        already_delivered,
        has_local_channel,
    };
    let NotificationDecision::Deliver { .. } = decide_notification(&facts) else {
        return Ok(None);
    };

    let fingerprint = digest(&canonical_json(&json!({
        "workspace_id": workspace_id,
        "dedupe_key": dedupe_key,
    }))?);
    let delivery_id = format!(
        "ndl-{}",
        fingerprint.strip_prefix("sha256:").unwrap_or(&fingerprint)
    );
    tx.execute(
        "INSERT INTO notification_deliveries(
            delivery_id, workspace_id, dedupe_key, source_event_id, channel_binding_id,
            attempt_runtime_id, attempt_host_epoch, status, attempt_count, next_attempt_at,
            last_error_code, created_at, settled_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'PENDING', 0, ?8, NULL, ?9, NULL)",
        params![
            delivery_id,
            workspace_id,
            dedupe_key,
            source_event_id,
            channel_binding_id,
            attempt_runtime_id,
            attempt_host_epoch.map(|value| value as i64),
            recorded_at,
            recorded_at,
        ],
    )
    .map_err(map_database_error)?;
    Ok(Some(delivery_id))
}
