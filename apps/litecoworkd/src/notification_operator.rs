//! Authenticated local Operator reads and preference writes for notifications.
//!
//! Authority: [`docs/API.md`](../../../docs/API.md) "User requests and
//! notifications", [`docs/DATA-MODEL.md`](../../../docs/DATA-MODEL.md)
//! "Notifications", and the `Notification` / `NotificationPage` /
//! `NotificationPreference` / `UpdateNotificationPreferenceRequest` OpenAPI
//! components.
//!
//! These routes read what the canonical `notification_deliveries` and
//! `notification_preferences` tables already contain, and the write route records
//! one versioned policy with its `notification.preference.changed.v1` event.
//! Nothing here decides whether a notification is due; that is the domain
//! `NotificationService`. A `SENT` status is transport acknowledgement only and is
//! never presented as Task completion.
//!
//! Every route is owner-scoped Core data, not Workspace-scoped execution, so they
//! use `authorized_data_workspace` and stay readable after the Workspace is
//! archived. The write route refuses an archived Workspace inside the storage
//! transaction, because a policy change is a mutation.

// Route handlers intentionally return full Axum Responses to preserve status, body, and headers.
#![allow(clippy::result_large_err)]

use super::*;
use serde::{Deserialize, Serialize};
use storage_core::{NotificationPreferenceRecord, NotificationRecord, QuietHours};

const DEFAULT_PAGE_LIMIT: usize = 50;
const MAX_PAGE_LIMIT: usize = 200;
const MAX_PREFERENCE_BODY_BYTES: usize = 8 * 1024;

pub(super) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/notifications", get(list_notifications))
        .route(
            "/v1/notification-preferences",
            get(list_notification_preferences),
        )
        .route(
            "/v1/notification-preferences/{event_class}",
            put(set_notification_preference),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotificationQuery {
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct NotificationPage {
    items: Vec<NotificationRecord>,
    next_cursor: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DeliveryCursor {
    version: u8,
    workspace_id: String,
    created_at: String,
    delivery_id: String,
}

/// Exactly the OpenAPI `UpdateNotificationPreferenceRequest` shape.
///
/// `PUT` replaces the whole policy, so an absent `quiet_hours` and an explicit
/// `null` both clear any stored window. There is no partial-update semantics on
/// this route.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateNotificationPreferenceBody {
    policy: String,
    preferred_channels: Vec<String>,
    #[serde(default)]
    quiet_hours: Option<QuietHours>,
}

async fn list_notifications(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Query(query): Query<NotificationQuery>,
) -> Result<Response, Response> {
    let workspace = authorized_data_workspace(&state, &headers)?;
    let limit = query.limit.unwrap_or(DEFAULT_PAGE_LIMIT);
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(invalid());
    }
    let (after_created_at, after_delivery_id) = match query.cursor.as_deref() {
        Some(encoded) => {
            let (created_at, delivery_id) = decode_cursor(encoded, &workspace.workspace_id)?;
            (Some(created_at), Some(delivery_id))
        }
        None => (None, None),
    };
    // Ask for one row beyond the page so `next_cursor` reflects a real next row
    // instead of an empty follow-up page. The storage limit is 201 for this.
    let mut items = state
        .store
        .list_notification_deliveries(
            &state.principal_id,
            &workspace.workspace_id,
            query.status.as_deref(),
            after_created_at.as_deref(),
            after_delivery_id.as_deref(),
            limit + 1,
        )
        .map_err(store_error)?;
    let next_cursor = if items.len() > limit {
        items.truncate(limit);
        let boundary = items.last().expect("a truncated page is not empty");
        Some(encode_cursor(
            &workspace.workspace_id,
            &boundary.created_at,
            &boundary.delivery_id,
        )?)
    } else {
        None
    };
    Ok(no_store(
        Json(NotificationPage { items, next_cursor }).into_response(),
    ))
}

async fn list_notification_preferences(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let workspace = authorized_data_workspace(&state, &headers)?;
    let preferences: Vec<NotificationPreferenceRecord> = state
        .store
        .list_notification_preferences(&state.principal_id, &workspace.workspace_id)
        .map_err(store_error)?;
    Ok(no_store(Json(preferences).into_response()))
}

/// Records one versioned event-class policy.
///
/// `If-Match` is required, matching the other versioned preference route in this
/// Operator: `0` means "no policy persisted yet", and any other value must equal
/// the persisted version. The write and its event commit in one storage
/// transaction; a replay with the same `Idempotency-Key` and the same canonical
/// request returns the committed record without writing a second event.
async fn set_notification_preference(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(event_class): Path<String>,
    body: Bytes,
) -> Result<Response, Response> {
    let workspace = authorized_data_workspace(&state, &headers)?;
    if body.len() > MAX_PREFERENCE_BODY_BYTES {
        return Err(payload_too_large());
    }
    let body: UpdateNotificationPreferenceBody =
        serde_json::from_slice(&body).map_err(|_| invalid())?;
    let request_id = idempotency_key(&headers)?;
    let expected_version = expected_version(&headers)?;
    let context = event_context(&state.runtime_id, &request_id).map_err(|_| unavailable())?;
    let preference = state
        .store
        .set_notification_preference(
            &state.principal_id,
            &workspace.workspace_id,
            &event_class,
            &body.policy,
            &body.preferred_channels,
            body.quiet_hours.as_ref(),
            expected_version,
            &request_id,
            &storage_sqlite::NotificationEventContext {
                event_id: context.event_id,
                origin_runtime_id: context.origin_runtime_id,
                hlc_timestamp: context.hlc_timestamp,
                correlation_id: context.correlation_id,
                causation_id: context.causation_id,
                recorded_at: context.recorded_at,
            },
        )
        .map_err(store_error)?;
    Ok(no_store(Json(preference).into_response()))
}

/// Parses the contract's `If-Match` version, accepting an optionally quoted
/// decimal. Unlike a stale-version check, a syntactically invalid value is a
/// request error, not a conflict.
fn expected_version(headers: &HeaderMap) -> Result<u64, Response> {
    let text = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(invalid)?
        .trim();
    let text = if text.starts_with('"') && text.ends_with('"') && text.len() >= 2 {
        &text[1..text.len() - 1]
    } else {
        text
    };
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    text.parse::<u64>().map_err(|_| invalid())
}

fn encode_cursor(
    workspace_id: &str,
    created_at: &str,
    delivery_id: &str,
) -> Result<String, Response> {
    let bytes = serde_json::to_vec(&DeliveryCursor {
        version: 1,
        workspace_id: workspace_id.to_owned(),
        created_at: created_at.to_owned(),
        delivery_id: delivery_id.to_owned(),
    })
    .map_err(|_| internal())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_cursor(encoded: &str, workspace_id: &str) -> Result<(String, String), Response> {
    if encoded.is_empty() || encoded.len() > 2048 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let cursor: DeliveryCursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != 1
        || cursor.workspace_id != workspace_id
        || !valid_text(&cursor.created_at, 64)
        || !valid_text(&cursor.delivery_id, 256)
    {
        return Err(invalid());
    }
    Ok((cursor.created_at, cursor.delivery_id))
}

fn valid_text(value: &str, max_len: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_len && !value.chars().any(char::is_control)
}

fn invalid() -> Response {
    operator_error(
        StatusCode::BAD_REQUEST,
        "INVALID_ARGUMENT",
        "Notification request is invalid",
    )
}

fn payload_too_large() -> Response {
    operator_error(
        StatusCode::PAYLOAD_TOO_LARGE,
        "INVALID_ARGUMENT",
        "Notification preference request exceeds the local body limit",
    )
}

fn unavailable() -> Response {
    operator_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "DEPENDENCY_UNAVAILABLE",
        "Notification storage is unavailable",
    )
}

fn internal() -> Response {
    operator_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "Notification read failed",
    )
}

fn store_error(error: storage_core::StoreError) -> Response {
    match error {
        storage_core::StoreError::NotFound => operator_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Notification history is unavailable",
        ),
        storage_core::StoreError::Invalid(message) if message == "WORKSPACE_ARCHIVED" => {
            operator_error(
                StatusCode::CONFLICT,
                "WORKSPACE_ARCHIVED",
                "Workspace is archived and rejects new notification policies",
            )
        }
        storage_core::StoreError::Conflict { .. } => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Notification preference version conflicts with current state",
        ),
        storage_core::StoreError::IdempotencyConflict => operator_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Idempotency-Key was reused for a different Notification preference",
        ),
        storage_core::StoreError::Invalid(_) => invalid(),
        _ => unavailable(),
    }
}

fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

const MAX_NOTIFICATION_DELIVERY_ATTEMPTS: u32 = 3;
const NOTIFICATION_RETRY_BASE_SECS: i64 = 30;
const NOTIFICATION_DRAIN_BATCH_LIMIT: usize = 32;

/// Claims due `PENDING` (or crashed `SENDING`) notification deliveries and settles them (`A-27`).
///
/// Local desktop deliveries (`channel_binding_id == None`) are acknowledged as `SENT` by the
/// active desktop runtime. External channel bindings without a connected transport adapter fail
/// closed with bounded exponential backoff (`PENDING` -> `FAILED` after 3 attempts) and never
/// fabricate external delivery.
pub(super) fn drain_due_notification_deliveries(state: &ApiState) -> usize {
    let now_dt = time::OffsetDateTime::now_utc();
    let Ok(now_rfc3339) = now_dt.format(&time::format_description::well_known::Rfc3339) else {
        return 0;
    };
    let host_epoch = 1_u64;
    let Ok(claimed) = state.store.claim_due_notification_deliveries(
        &state.runtime_id,
        host_epoch,
        &now_rfc3339,
        NOTIFICATION_DRAIN_BATCH_LIMIT,
    ) else {
        return 0;
    };
    let mut settled_count = 0usize;
    for delivery in claimed {
        let settlement = if delivery.channel_binding_id.is_none() {
            storage_sqlite::NotificationDeliverySettlement::Sent {
                settled_at: now_rfc3339.clone(),
            }
        } else if delivery.attempt_count >= MAX_NOTIFICATION_DELIVERY_ATTEMPTS {
            storage_sqlite::NotificationDeliverySettlement::Failed {
                settled_at: now_rfc3339.clone(),
                error_code: "CHANNEL_TRANSPORT_UNAVAILABLE".to_owned(),
            }
        } else {
            let backoff_secs = NOTIFICATION_RETRY_BASE_SECS
                .saturating_mul(1_i64 << delivery.attempt_count.saturating_sub(1).min(4));
            let next_attempt_at = now_dt
                .checked_add(time::Duration::seconds(backoff_secs))
                .and_then(|dt| dt.format(&time::format_description::well_known::Rfc3339).ok())
                .unwrap_or_else(|| now_rfc3339.clone());
            storage_sqlite::NotificationDeliverySettlement::Retry {
                next_attempt_at,
                error_code: "CHANNEL_TRANSPORT_UNAVAILABLE".to_owned(),
            }
        };
        if matches!(
            state.store.settle_notification_delivery(
                &delivery.delivery_id,
                &state.runtime_id,
                host_epoch,
                settlement,
            ),
            Ok(true)
        ) {
            settled_count += 1;
        }
    }
    settled_count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_round_trips_only_for_its_own_workspace() {
        let Ok(encoded) = encode_cursor("workspace-1", "2026-10-21T09:00:00Z", "delivery-1") else {
            panic!("cursor encodes");
        };
        let Ok((created_at, delivery_id)) = decode_cursor(&encoded, "workspace-1") else {
            panic!("cursor decodes");
        };
        assert_eq!(created_at, "2026-10-21T09:00:00Z");
        assert_eq!(delivery_id, "delivery-1");
        assert!(decode_cursor(&encoded, "workspace-2").is_err());
    }

    #[test]
    fn a_malformed_or_tampered_cursor_is_rejected() {
        assert!(decode_cursor("", "workspace-1").is_err());
        assert!(decode_cursor("not-base64", "workspace-1").is_err());
        let Ok(encoded) = encode_cursor("workspace-1", "2026-10-21T09:00:00Z", "delivery-1") else {
            panic!("cursor encodes");
        };
        assert!(decode_cursor(&encoded, "workspace-1").is_ok());
        assert!(decode_cursor(&format!("{encoded}x"), "workspace-1").is_err());
    }

    #[test]
    fn a_cursor_carrying_a_control_character_is_rejected() {
        let bytes = serde_json::to_vec(&DeliveryCursor {
            version: 1,
            workspace_id: "workspace-1".to_owned(),
            created_at: "2026-10-21T09:00:00Z".to_owned(),
            delivery_id: "delivery\u{0007}".to_owned(),
        })
        .expect("cursor serializes");
        let encoded = URL_SAFE_NO_PAD.encode(bytes);
        assert!(decode_cursor(&encoded, "workspace-1").is_err());
    }

    #[test]
    fn a_cursor_for_another_version_is_rejected() {
        let bytes = serde_json::to_vec(&DeliveryCursor {
            version: 2,
            workspace_id: "workspace-1".to_owned(),
            created_at: "2026-10-21T09:00:00Z".to_owned(),
            delivery_id: "delivery-1".to_owned(),
        })
        .expect("cursor serializes");
        let encoded = URL_SAFE_NO_PAD.encode(bytes);
        assert!(decode_cursor(&encoded, "workspace-1").is_err());
    }

    fn if_match(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_MATCH,
            HeaderValue::from_str(value).expect("header value"),
        );
        headers
    }

    #[test]
    fn if_match_accepts_a_bare_or_quoted_decimal() {
        assert_eq!(expected_version(&if_match("0")).expect("zero is valid"), 0);
        assert_eq!(
            expected_version(&if_match("\"3\"")).expect("quoted is valid"),
            3
        );
    }

    #[test]
    fn a_missing_or_non_decimal_if_match_is_a_request_error() {
        assert!(expected_version(&HeaderMap::new()).is_err());
        assert!(expected_version(&if_match("abc")).is_err());
        assert!(expected_version(&if_match("\"\"")).is_err());
        assert!(expected_version(&if_match("-1")).is_err());
        assert!(expected_version(&if_match("1 2")).is_err());
    }
}
