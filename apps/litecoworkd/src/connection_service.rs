//! ConnectionService device-authorization spine (006-T05).
//!
//! Owns the GitHub App device-flow lifecycle outside SQLite for the short-lived
//! device code, and coordinates AuthAttempt / Connection commits through storage.
//! Production routes stay unmounted until Trust/Operator wiring lands; this module
//! is compiled and unit-tested so cancel never leaves a usable Connection.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "ConnectionService mounts through Operator routes in later 006 tasks"
    )
)]

use std::collections::HashMap;
use std::sync::Mutex;

use storage_core::{SecretKind, SecretStore, StoreError};
use storage_sqlite::{
    AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, ConnectionProjection,
    KeystoreAvailability, OsSecretStore, SqliteConnectionStore,
};

use crate::brokered_http::{BrokeredHttpClient, BrokeredHttpPurpose};
use crate::connection_secret_broker::ConnectionSecretBroker;

const VERIFICATION_URI: &str = "https://github.com/login/device";
const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const DEVICE_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const GITHUB_APP_PROVIDER_REF: &str = "github.app";

/// Owner-safe Connect readiness projection (no secrets, no client id bytes).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeviceAuthorizationAvailability {
    pub(crate) app_client_configured: bool,
    pub(crate) keystore: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConnectError {
    KeystoreUnavailable,
    MissingAppClientId,
    AuthAttemptNotFound,
    ConnectionNotFound,
    AuthAttemptConflict,
    ConnectionConflict,
    Cancelled,
    Denied,
    Expired,
    InvalidProviderResponse,
    Broker(String),
    Storage(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::KeystoreUnavailable => write!(formatter, "OS keystore is unavailable"),
            Self::MissingAppClientId => write!(formatter, "GitHub App client ID is not configured"),
            Self::AuthAttemptNotFound => write!(formatter, "AuthAttempt was not found"),
            Self::ConnectionNotFound => write!(formatter, "Connection was not found"),
            Self::AuthAttemptConflict => write!(formatter, "AuthAttempt version conflict"),
            Self::ConnectionConflict => write!(formatter, "Connection version conflict"),
            Self::Cancelled => write!(formatter, "device authorization was cancelled"),
            Self::Denied => write!(formatter, "device authorization was denied"),
            Self::Expired => write!(formatter, "device authorization expired"),
            Self::InvalidProviderResponse => {
                write!(formatter, "provider device-code response is invalid")
            }
            Self::Broker(detail) => write!(formatter, "brokered HTTP refused: {detail}"),
            Self::Storage(detail) => write!(formatter, "storage error: {detail}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeviceAuthorizationState {
    Pending,
    Authorized { connection_id: String },
    Cancelled,
    Denied,
    Expired,
}

/// Daemon-memory device code for one AuthAttempt. Never persisted or logged.
struct LiveDeviceCode {
    device_code: zeroize::Zeroizing<String>,
    interval_seconds: u32,
}

/// Provider device-code fields retained only long enough to stage the AuthAttempt.
#[derive(Debug)]
pub(crate) struct ParsedDeviceCode {
    device_code: zeroize::Zeroizing<String>,
    user_code: String,
    verification_uri: String,
    expires_in_seconds: u64,
    interval_seconds: u32,
}

/// Safe begin projection for the authenticated settings surface. Never includes device_code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceAuthorizationBeginView {
    pub auth_attempt_id: String,
    pub version: u64,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_at: String,
    pub interval_seconds: u32,
}

/// Build the fixed GitHub App device-code request body (`offline_access` only).
pub(crate) fn device_code_request_body(client_id: &str) -> Result<zeroize::Zeroizing<Vec<u8>>, ConnectError> {
    if client_id.trim().is_empty() {
        return Err(ConnectError::MissingAppClientId);
    }
    let encoded = serde_json::json!({
        "client_id": client_id,
        "scope": "offline_access",
    })
    .to_string()
    .into_bytes();
    Ok(zeroize::Zeroizing::new(encoded))
}

/// Parse a GitHub device-code JSON body and refuse any verification URI other than the fixed one.
pub(crate) fn parse_device_code_response(body: &[u8]) -> Result<ParsedDeviceCode, ConnectError> {
    #[derive(serde::Deserialize)]
    struct RawDeviceCode {
        device_code: String,
        user_code: String,
        verification_uri: String,
        #[serde(default)]
        verification_uri_complete: Option<String>,
        expires_in: u64,
        interval: u32,
    }
    let raw: RawDeviceCode =
        serde_json::from_slice(body).map_err(|_| ConnectError::InvalidProviderResponse)?;
    let _ = raw.verification_uri_complete;
    if raw.device_code.trim().is_empty()
        || raw.user_code.trim().is_empty()
        || raw.expires_in == 0
        || raw.interval == 0
    {
        return Err(ConnectError::InvalidProviderResponse);
    }
    if raw.verification_uri != VERIFICATION_URI {
        return Err(ConnectError::InvalidProviderResponse);
    }
    Ok(ParsedDeviceCode {
        device_code: zeroize::Zeroizing::new(raw.device_code),
        user_code: raw.user_code,
        verification_uri: VERIFICATION_URI.to_owned(),
        expires_in_seconds: raw.expires_in,
        interval_seconds: raw.interval,
    })
}

fn expires_at_from_now(expires_in_seconds: u64) -> Result<String, ConnectError> {
    let now = time::OffsetDateTime::now_utc();
    let expiry = now
        .checked_add(time::Duration::seconds(expires_in_seconds as i64))
        .ok_or_else(|| ConnectError::Storage("expiry overflow".to_owned()))?;
    expiry
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| ConnectError::Storage("expiry format failed".to_owned()))
}

/// Outcome of one device-token poll body. Token bytes never leave the Authorized arm
/// except into SecretStore::write_at.
#[derive(Debug)]
pub(crate) enum DeviceTokenPollOutcome {
    AuthorizationPending,
    SlowDown,
    Denied,
    Expired,
    Authorized {
        access_token: zeroize::Zeroizing<String>,
        refresh_token: zeroize::Zeroizing<String>,
    },
}

/// Parse a GitHub device-token JSON body (Accept: application/json).
pub(crate) fn parse_device_token_response(body: &[u8]) -> Result<DeviceTokenPollOutcome, ConnectError> {
    #[derive(serde::Deserialize)]
    struct RawToken {
        #[serde(default)]
        access_token: Option<String>,
        #[serde(default)]
        refresh_token: Option<String>,
        #[serde(default)]
        error: Option<String>,
    }
    let raw: RawToken =
        serde_json::from_slice(body).map_err(|_| ConnectError::InvalidProviderResponse)?;
    if let Some(error) = raw.error.as_deref() {
        return match error {
            "authorization_pending" => Ok(DeviceTokenPollOutcome::AuthorizationPending),
            "slow_down" => Ok(DeviceTokenPollOutcome::SlowDown),
            "access_denied" => Ok(DeviceTokenPollOutcome::Denied),
            "expired_token" => Ok(DeviceTokenPollOutcome::Expired),
            _ => Err(ConnectError::InvalidProviderResponse),
        };
    }
    let access = raw
        .access_token
        .filter(|value| !value.trim().is_empty())
        .ok_or(ConnectError::InvalidProviderResponse)?;
    let refresh = raw
        .refresh_token
        .filter(|value| !value.trim().is_empty())
        .ok_or(ConnectError::InvalidProviderResponse)?;
    Ok(DeviceTokenPollOutcome::Authorized {
        access_token: zeroize::Zeroizing::new(access),
        refresh_token: zeroize::Zeroizing::new(refresh),
    })
}

fn lock_error(name: &'static str) -> ConnectError {
    ConnectError::Storage(format!("{name} lock poisoned"))
}

fn allocate_opaque_secret_ref_id() -> Result<String, ConnectError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| ConnectError::Storage("entropy unavailable".to_owned()))?;
    Ok(format!("secret_{}", hex::encode(bytes)))
}

/// ConnectionService with fail-closed begin when keystore or App client ID is missing.
pub(crate) struct ConnectionService {
    app_client_id: Option<String>,
    brokered_http: BrokeredHttpClient,
    secret_broker: SecretBrokerHolder,
    live_device_codes: Mutex<HashMap<String, LiveDeviceCode>>,
    /// In-process AuthAttempt state used when no SQLite store is attached (unit tests).
    attempts: Mutex<HashMap<String, InMemoryAuthAttempt>>,
    /// Durable AuthAttempt / Connection store. When present, cancel and stage go through it.
    connection_store: Option<SqliteConnectionStore>,
}

#[derive(Clone, Debug)]
struct InMemoryAuthAttempt {
    workspace_id: String,
    version: u64,
    state: DeviceAuthorizationState,
}

/// Test seams swap the resolver/exchange behind the same broker surface;
/// production always uses the OS keystore holder.
enum SecretBrokerHolder {
    Os(ConnectionSecretBroker<OsSecretStore>),
    #[cfg(test)]
    Memory(ConnectionSecretBroker<crate::connection_secret_broker::TestMemorySecretResolver>),
}

impl SecretBrokerHolder {
    fn with_secret<T, F>(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &storage_core::SecretRef,
        f: F,
    ) -> Result<T, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<T, StoreError>,
    {
        match self {
            SecretBrokerHolder::Os(broker) => broker.with_secret(workspace_id, secret_kind, secret_ref, f),
            #[cfg(test)]
            SecretBrokerHolder::Memory(broker) => {
                broker.with_secret(workspace_id, secret_kind, secret_ref, f)
            }
        }
    }
}

impl ConnectionService {
    pub(crate) fn new(app_client_id: Option<String>) -> Result<Self, ConnectError> {
        Self::new_inner(app_client_id, None)
    }

    pub(crate) fn new_with_store(
        app_client_id: Option<String>,
        connection_store: SqliteConnectionStore,
    ) -> Result<Self, ConnectError> {
        Self::new_inner(app_client_id, Some(connection_store))
    }

    fn new_inner(
        app_client_id: Option<String>,
        connection_store: Option<SqliteConnectionStore>,
    ) -> Result<Self, ConnectError> {
        Ok(Self {
            app_client_id,
            brokered_http: BrokeredHttpClient::new()
                .map_err(|error| ConnectError::Broker(error.to_string()))?,
            secret_broker: SecretBrokerHolder::Os(ConnectionSecretBroker::new(OsSecretStore)),
            live_device_codes: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
            connection_store,
        })
    }


    #[cfg(test)]
    pub(crate) fn with_fake_broker_for_test(
        connection_store: SqliteConnectionStore,
        exchange: crate::brokered_http::FakeBrokerExchange,
        seed_workspace_id: &str,
        seed_secret_ref_id: &str,
        token: &[u8],
    ) -> Result<Self, ConnectError> {
        use storage_core::SecretStore as _;
        let resolver = crate::connection_secret_broker::TestMemorySecretResolver::default();
        let mut bytes = token.to_vec();
        resolver
            .write_at(seed_workspace_id, SecretKind::Token, seed_secret_ref_id, &mut bytes)
            .map_err(|error| ConnectError::Storage(error.to_string()))?;
        Ok(Self {
            app_client_id: None,
            brokered_http: crate::brokered_http::BrokeredHttpClient::with_fake_exchange(exchange),
            secret_broker: SecretBrokerHolder::Memory(ConnectionSecretBroker::new(resolver)),
            live_device_codes: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
            connection_store: Some(connection_store),
        })
    }

    /// Prove the CONNECTED Connection's opaque access SecretRef resolves in the
    /// OS keystore without returning token bytes. Used before Invocation admission.
    pub(crate) fn prove_access_token_resolvable(
        &self,
        workspace_id: &str,
        connection_id: &str,
    ) -> Result<(), ConnectError> {
        let Some(store) = self.connection_store.as_ref() else {
            return Err(ConnectError::Storage(
                "Connection store is unavailable for token resolve".into(),
            ));
        };
        let secret_ref_id = store
            .find_connected_access_secret_ref_id(workspace_id, connection_id)
            .map_err(|error| ConnectError::Storage(error.to_string()))?
            .ok_or(ConnectError::KeystoreUnavailable)?;
        let secret_ref = storage_core::SecretRef {
            secret_ref_id: secret_ref_id.clone(),
            provider_ref: format!("github.app.access:{secret_ref_id}"),
            placement: storage_core::SecretPlacement::LocalOnly,
        };
        self.secret_broker
            .with_secret(workspace_id, SecretKind::Token, &secret_ref, |_bytes| Ok(()))
            .map_err(|_| ConnectError::KeystoreUnavailable)?;
        Ok(())
    }

    /// Brokered golden-read GET with token injection. Returns only status/byte
    /// metadata (never token bytes or raw provider body content).
    pub(crate) async fn brokered_golden_issues_read(
        &self,
        workspace_id: &str,
        connection_id: &str,
        repository_owner: &str,
        repository_name: &str,
    ) -> Result<crate::capability_broker::GoldenReadResult, ConnectError> {
        let Some(store) = self.connection_store.as_ref() else {
            return Err(ConnectError::Storage(
                "Connection store is unavailable for golden read".into(),
            ));
        };
        let secret_ref_id = store
            .find_connected_access_secret_ref_id(workspace_id, connection_id)
            .map_err(|error| ConnectError::Storage(error.to_string()))?
            .ok_or(ConnectError::KeystoreUnavailable)?;
        let secret_ref = storage_core::SecretRef {
            secret_ref_id: secret_ref_id.clone(),
            provider_ref: format!("github.app.access:{secret_ref_id}"),
            placement: storage_core::SecretPlacement::LocalOnly,
        };
        let url = crate::capability_broker::golden_read_issues_url(
            repository_owner,
            repository_name,
        )
        .map_err(|error| ConnectError::Broker(error.to_string()))?;
        let headers = self
            .secret_broker
            .with_secret(workspace_id, SecretKind::Token, &secret_ref, |bytes| {
                let token = std::str::from_utf8(bytes).map_err(|_| {
                    storage_core::StoreError::Invalid("access token encoding is invalid".into())
                })?;
                if token.trim().is_empty() || token.chars().any(char::is_control) {
                    return Err(storage_core::StoreError::Invalid(
                        "access token is empty or contains control characters".into(),
                    ));
                }
                let mut headers = reqwest::header::HeaderMap::new();
                let value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| {
                        storage_core::StoreError::Invalid(
                            "access token is not a valid Authorization header".into(),
                        )
                    })?;
                headers.insert(reqwest::header::AUTHORIZATION, value);
                Ok(headers)
            })
            .map_err(|_| ConnectError::KeystoreUnavailable)?;
        let response = self
            .brokered_http
            .exchange(
                reqwest::Method::GET,
                &url,
                BrokeredHttpPurpose::Invocation,
                headers,
                None,
            )
            .await
            .map_err(|error| ConnectError::Broker(error.to_string()))?;
        let truncated = response.body.len() >= 1024 * 1024;
        Ok(crate::capability_broker::GoldenReadResult {
            connection_id: connection_id.to_owned(),
            repository: format!("{repository_owner}/{repository_name}"),
            operation_id: "github.issues.read".to_owned(),
            http_status: response.status,
            body_bytes: response.body.len(),
            truncated,
        })
    }

    /// Brokered golden-write POST (GitHub issue comment) with token injection.
    /// Caller must have already passed the exact APPROVED action-digest fence.
    /// Returns only status/byte metadata (never token bytes or raw provider body).
    pub(crate) async fn brokered_golden_issue_comment_post(
        &self,
        workspace_id: &str,
        request: &crate::capability_broker::GoldenWriteRequest,
        action_digest: &str,
    ) -> Result<crate::capability_broker::GoldenWriteResult, ConnectError> {
        let Some(store) = self.connection_store.as_ref() else {
            return Err(ConnectError::Storage(
                "Connection store is unavailable for golden write".into(),
            ));
        };
        let secret_ref_id = store
            .find_connected_access_secret_ref_id(workspace_id, &request.connection_id)
            .map_err(|error| ConnectError::Storage(error.to_string()))?
            .ok_or(ConnectError::KeystoreUnavailable)?;
        let secret_ref = storage_core::SecretRef {
            secret_ref_id: secret_ref_id.clone(),
            provider_ref: format!("github.app.access:{secret_ref_id}"),
            placement: storage_core::SecretPlacement::LocalOnly,
        };
        let tagged_body = crate::capability_broker::prepare_golden_write_body(request)
            .map_err(|error| ConnectError::Broker(error.to_string()))?;
        let url = crate::capability_broker::golden_write_comment_url(
            &request.repository_owner,
            &request.repository_name,
            request.issue_number,
        )
        .map_err(|error| ConnectError::Broker(error.to_string()))?;
        let payload = serde_json::json!({ "body": tagged_body }).to_string().into_bytes();
        let headers = self
            .secret_broker
            .with_secret(workspace_id, SecretKind::Token, &secret_ref, |bytes| {
                let token = std::str::from_utf8(bytes).map_err(|_| {
                    storage_core::StoreError::Invalid("access token encoding is invalid".into())
                })?;
                if token.trim().is_empty() || token.chars().any(char::is_control) {
                    return Err(storage_core::StoreError::Invalid(
                        "access token is empty or contains control characters".into(),
                    ));
                }
                let mut headers = reqwest::header::HeaderMap::new();
                let value = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| {
                        storage_core::StoreError::Invalid(
                            "access token is not a valid Authorization header".into(),
                        )
                    })?;
                headers.insert(reqwest::header::AUTHORIZATION, value);
                headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    reqwest::header::HeaderValue::from_static("application/json"),
                );
                Ok(headers)
            })
            .map_err(|_| ConnectError::KeystoreUnavailable)?;
        let response = self
            .brokered_http
            .exchange(
                reqwest::Method::POST,
                &url,
                BrokeredHttpPurpose::Invocation,
                headers,
                Some(zeroize::Zeroizing::new(payload)),
            )
            .await
            .map_err(|error| ConnectError::Broker(error.to_string()))?;
        Ok(crate::capability_broker::GoldenWriteResult {
            connection_id: request.connection_id.clone(),
            repository: format!("{}/{}", request.repository_owner, request.repository_name),
            issue_number: request.issue_number,
            operation_id: "github.issues.comment.create".to_owned(),
            invocation_id: request.invocation_id.clone(),
            action_digest: action_digest.to_owned(),
            http_status: response.status,
            body_bytes: response.body.len(),
            comment_id: serde_json::from_slice::<serde_json::Value>(&response.body)
                .ok()
                .and_then(|value| value.get("id").and_then(serde_json::Value::as_u64)),
        })
    }

    /// Non-secret readiness probe for Discover Connect GitHub (006-T13).
    /// Never returns client IDs, tokens, or keystore material.
    pub(crate) fn device_authorization_availability(&self) -> DeviceAuthorizationAvailability {
        let app_client_configured = self
            .app_client_id
            .as_ref()
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false);
        let keystore = match OsSecretStore.probe_availability() {
            KeystoreAvailability::Available => "AVAILABLE",
            KeystoreAvailability::Unavailable => "UNAVAILABLE",
        };
        DeviceAuthorizationAvailability {
            app_client_configured,
            keystore: keystore.to_owned(),
        }
    }

    /// Fail closed when the App client ID is absent or the OS keystore cannot be probed.
    pub(crate) fn begin_is_available(&self) -> Result<(), ConnectError> {
        let availability = self.device_authorization_availability();
        if !availability.app_client_configured {
            return Err(ConnectError::MissingAppClientId);
        }
        if availability.keystore != "AVAILABLE" {
            return Err(ConnectError::KeystoreUnavailable);
        }
        // Keep allowlisted URLs named so future begin() cannot drift off T04.
        let _ = (DEVICE_CODE_URL, DEVICE_TOKEN_URL, VERIFICATION_URI);
        let _ = BrokeredHttpPurpose::DeviceCode;
        Ok(())
    }

    /// Brokered device-code begin against the fixed GitHub App endpoint.
    /// Returns only the UI-safe begin view; `device_code` stays daemon-local.
    pub(crate) async fn begin_device_authorization(
        &self,
        workspace_id: &str,
        principal_id: &str,
        auth_attempt_id: &str,
        request_id: &str,
    ) -> Result<DeviceAuthorizationBeginView, ConnectError> {
        self.begin_is_available()?;
        let client_id = self
            .app_client_id
            .as_ref()
            .filter(|value| !value.trim().is_empty())
            .ok_or(ConnectError::MissingAppClientId)?;
        let body = device_code_request_body(client_id)?;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        let response = self
            .brokered_http
            .exchange(
                reqwest::Method::POST,
                DEVICE_CODE_URL,
                BrokeredHttpPurpose::DeviceCode,
                headers,
                Some(body),
            )
            .await
            .map_err(|error| ConnectError::Broker(error.to_string()))?;
        if response.status != 200 {
            return Err(ConnectError::InvalidProviderResponse);
        }
        self.accept_device_code_begin(
            workspace_id,
            principal_id,
            auth_attempt_id,
            request_id,
            &response.body,
        )
    }

    /// One brokered device-token poll. Honors cancel fencing and never returns token bytes.
    pub(crate) async fn poll_device_authorization(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
        connection_id: &str,
        secret_store: &impl SecretStore,
    ) -> Result<DeviceAuthorizationState, ConnectError> {
        let client_id = self
            .app_client_id
            .as_ref()
            .filter(|value| !value.trim().is_empty())
            .ok_or(ConnectError::MissingAppClientId)?
            .clone();
        let device_code = {
            let codes = self
                .live_device_codes
                .lock()
                .map_err(|_| lock_error("device code map"))?;
            codes
                .get(auth_attempt_id)
                .map(|live| live.device_code.clone())
                .ok_or(ConnectError::AuthAttemptNotFound)?
        };
        // Cancel/version/workspace fence before any provider call.
        {
            let attempts = self
                .attempts
                .lock()
                .map_err(|_| lock_error("auth attempt map"))?;
            let attempt = attempts
                .get(auth_attempt_id)
                .ok_or(ConnectError::AuthAttemptNotFound)?;
            if attempt.workspace_id != workspace_id {
                return Err(ConnectError::AuthAttemptNotFound);
            }
            if attempt.version != expected_version {
                return Err(ConnectError::AuthAttemptConflict);
            }
            if matches!(
                attempt.state,
                DeviceAuthorizationState::Cancelled
                    | DeviceAuthorizationState::Denied
                    | DeviceAuthorizationState::Expired
            ) {
                return Err(ConnectError::Cancelled);
            }
        }
        let body = serde_json::json!({
            "client_id": client_id,
            "device_code": device_code.as_str(),
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
        })
        .to_string()
        .into_bytes();
        let body = zeroize::Zeroizing::new(body);
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            reqwest::header::HeaderValue::from_static("application/json"),
        );
        let response = self
            .brokered_http
            .exchange(
                reqwest::Method::POST,
                DEVICE_TOKEN_URL,
                BrokeredHttpPurpose::DeviceToken,
                headers,
                Some(body),
            )
            .await
            .map_err(|error| ConnectError::Broker(error.to_string()))?;
        // Drop device_code bytes from this frame after the request body is built.
        drop(device_code);
        match parse_device_token_response(&response.body)? {
            DeviceTokenPollOutcome::AuthorizationPending | DeviceTokenPollOutcome::SlowDown => {
                Ok(DeviceAuthorizationState::Pending)
            }
            DeviceTokenPollOutcome::Denied => {
                self.live_device_codes
                    .lock()
                    .map_err(|_| lock_error("device code map"))?
                    .remove(auth_attempt_id);
                if let Some(attempt) = self
                    .attempts
                    .lock()
                    .map_err(|_| lock_error("auth attempt map"))?
                    .get_mut(auth_attempt_id)
                {
                    attempt.state = DeviceAuthorizationState::Denied;
                }
                Err(ConnectError::Denied)
            }
            DeviceTokenPollOutcome::Expired => {
                self.live_device_codes
                    .lock()
                    .map_err(|_| lock_error("device code map"))?
                    .remove(auth_attempt_id);
                if let Some(attempt) = self
                    .attempts
                    .lock()
                    .map_err(|_| lock_error("auth attempt map"))?
                    .get_mut(auth_attempt_id)
                {
                    attempt.state = DeviceAuthorizationState::Expired;
                }
                Err(ConnectError::Expired)
            }
            DeviceTokenPollOutcome::Authorized {
                access_token,
                refresh_token,
            } => {
                let mut access = access_token.as_bytes().to_vec();
                let mut refresh = refresh_token.as_bytes().to_vec();
                self.finalize_authorized_device_tokens(
                    secret_store,
                    workspace_id,
                    auth_attempt_id,
                    expected_version,
                    connection_id,
                    &mut access,
                    &mut refresh,
                )
            }
        }
    }

    /// Complete begin after a validated provider device-code response (no live HTTP here).
    /// Stages PENDING AuthAttempt, keeps `device_code` in daemon memory only, and returns
    /// the UI-safe user code plus the fixed verification URI.
    pub(crate) fn accept_device_code_begin(
        &self,
        workspace_id: &str,
        principal_id: &str,
        auth_attempt_id: &str,
        request_id: &str,
        provider_body: &[u8],
    ) -> Result<DeviceAuthorizationBeginView, ConnectError> {
        self.begin_is_available()?;
        let parsed = parse_device_code_response(provider_body)?;
        let expires_at = expires_at_from_now(parsed.expires_in_seconds)?;
        let version = self.stage_pending_device_auth(
            workspace_id,
            principal_id,
            auth_attempt_id,
            request_id,
            &expires_at,
        )?;
        self.live_device_codes
            .lock()
            .map_err(|_| lock_error("device code map"))?
            .insert(
                auth_attempt_id.to_owned(),
                LiveDeviceCode {
                    device_code: parsed.device_code,
                    interval_seconds: parsed.interval_seconds,
                },
            );
        Ok(DeviceAuthorizationBeginView {
            auth_attempt_id: auth_attempt_id.to_owned(),
            version,
            user_code: parsed.user_code,
            verification_uri: parsed.verification_uri,
            expires_at,
            interval_seconds: parsed.interval_seconds,
        })
    }

    /// Stage a PENDING device-auth AuthAttempt before the brokered device-code call.
    pub(crate) fn stage_pending_device_auth(
        &self,
        workspace_id: &str,
        principal_id: &str,
        auth_attempt_id: &str,
        request_id: &str,
        expires_at: &str,
    ) -> Result<u64, ConnectError> {
        self.begin_is_available()?;
        if let Some(store) = &self.connection_store {
            let record = AuthAttemptRecord {
                auth_attempt_id: auth_attempt_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                principal_id: principal_id.to_owned(),
                provider_ref: GITHUB_APP_PROVIDER_REF.to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: expires_at.to_owned(),
                version: 1,
                request_id: request_id.to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            };
            store
                .insert_pending_device_auth(record)
                .map_err(map_store_error)?;
            let mut attempts = self
                .attempts
                .lock()
                .map_err(|_| lock_error("auth attempt map"))?;
            attempts.insert(
                auth_attempt_id.to_owned(),
                InMemoryAuthAttempt {
                    workspace_id: workspace_id.to_owned(),
                    version: 1,
                    state: DeviceAuthorizationState::Pending,
                },
            );
            return Ok(1);
        }
        let mut attempts = self
            .attempts
            .lock()
            .map_err(|_| lock_error("auth attempt map"))?;
        attempts.insert(
            auth_attempt_id.to_owned(),
            InMemoryAuthAttempt {
                workspace_id: workspace_id.to_owned(),
                version: 1,
                state: DeviceAuthorizationState::Pending,
            },
        );
        let _ = (&self.brokered_http, &self.secret_broker, principal_id, request_id, expires_at);
        Ok(1)
    }

    pub(crate) fn cancel_device_authorization(
        &self,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
    ) -> Result<DeviceAuthorizationState, ConnectError> {
        if let Some(store) = &self.connection_store {
            let cancelled = store
                .cancel_device_auth(workspace_id, auth_attempt_id, expected_version)
                .map_err(map_store_error)?;
            self.live_device_codes
                .lock()
                .map_err(|_| lock_error("device code map"))?
                .remove(auth_attempt_id);
            let mut attempts = self
                .attempts
                .lock()
                .map_err(|_| lock_error("auth attempt map"))?;
            if let Some(attempt) = attempts.get_mut(auth_attempt_id) {
                attempt.state = DeviceAuthorizationState::Cancelled;
                attempt.version = cancelled.version;
            }
            debug_assert_eq!(cancelled.state, AuthAttemptState::Cancelled);
            return Ok(DeviceAuthorizationState::Cancelled);
        }
        let mut attempts = self
            .attempts
            .lock()
            .map_err(|_| lock_error("auth attempt map"))?;
        let attempt = attempts
            .get_mut(auth_attempt_id)
            .ok_or(ConnectError::AuthAttemptNotFound)?;
        if attempt.workspace_id != workspace_id {
            return Err(ConnectError::AuthAttemptNotFound);
        }
        if attempt.version != expected_version {
            return Err(ConnectError::AuthAttemptConflict);
        }
        attempt.state = DeviceAuthorizationState::Cancelled;
        attempt.version = attempt
            .version
            .checked_add(1)
            .ok_or_else(|| ConnectError::Storage("AuthAttempt version overflow".to_owned()))?;
        self.live_device_codes
            .lock()
            .map_err(|_| lock_error("device code map"))?
            .remove(auth_attempt_id);
        Ok(DeviceAuthorizationState::Cancelled)
    }

    /// Test/helper: stage a PENDING AuthAttempt without calling GitHub.
    pub(crate) fn stage_pending_for_test(
        &self,
        auth_attempt_id: &str,
        workspace_id: &str,
    ) -> Result<u64, StoreError> {
        self.stage_pending_device_auth(
            workspace_id,
            "principal-test",
            auth_attempt_id,
            &format!("request-{auth_attempt_id}"),
            "2099-01-01T00:00:00Z",
        )
        .map_err(|error| match error {
            ConnectError::AuthAttemptConflict => StoreError::Conflict {
                expected: None,
                actual: None,
            },
            ConnectError::AuthAttemptNotFound => StoreError::NotFound,
            other => StoreError::Invalid(other.to_string()),
        })
    }

    pub(crate) fn has_usable_connection_for_test(&self, auth_attempt_id: &str) -> bool {
        let Ok(attempts) = self.attempts.lock() else {
            return false;
        };
        matches!(
            attempts.get(auth_attempt_id).map(|attempt| &attempt.state),
            Some(DeviceAuthorizationState::Authorized { .. })
        )
    }

    pub(crate) fn has_usable_durable_connection_for_test(
        &self,
        workspace_id: &str,
        connection_id: &str,
    ) -> bool {
        let Some(store) = &self.connection_store else {
            return false;
        };
        matches!(
            store.connection_status(workspace_id, connection_id).as_deref(),
            Ok("CONNECTED")
        )
    }

    /// Finalize an Authorized token poll: stage custody refs, write_at both tokens,
    /// then commit Connection CONNECTED + AuthAttempt SUCCEEDED. On commit failure,
    /// removes the staged SecretRefs idempotently and leaves cleanup to the caller.
    pub(crate) fn finalize_authorized_device_tokens<S: SecretStore>(
        &self,
        secret_store: &S,
        workspace_id: &str,
        auth_attempt_id: &str,
        expected_version: u64,
        connection_id: &str,
        access_token: &mut [u8],
        refresh_token: &mut [u8],
    ) -> Result<DeviceAuthorizationState, ConnectError> {
        let Some(store) = &self.connection_store else {
            access_token.fill(0);
            refresh_token.fill(0);
            return Err(ConnectError::Storage(
                "SqliteConnectionStore required for CONNECTED commit".to_owned(),
            ));
        };
        let access_ref = allocate_opaque_secret_ref_id()?;
        let refresh_ref = allocate_opaque_secret_ref_id()?;
        let staged = store
            .stage_token_custody_pending(
                workspace_id,
                auth_attempt_id,
                expected_version,
                &access_ref,
                &refresh_ref,
            )
            .map_err(map_store_error)?;
        debug_assert_eq!(staged.state, AuthAttemptState::TokenCustodyPending);

        let write_access = secret_store.write_at(
            workspace_id,
            SecretKind::Token,
            &access_ref,
            access_token,
        );
        let write_refresh = secret_store.write_at(
            workspace_id,
            SecretKind::Token,
            &refresh_ref,
            refresh_token,
        );
        access_token.fill(0);
        refresh_token.fill(0);
        write_access.map_err(|error| ConnectError::Storage(error.to_string()))?;
        if let Err(error) = write_refresh {
            let _ = secret_store.remove(
                workspace_id,
                SecretKind::Token,
                &storage_core::SecretRef {
                    secret_ref_id: access_ref.clone(),
                    provider_ref: format!("cleanup:{access_ref}"),
                    placement: storage_core::SecretPlacement::LocalOnly,
                },
            );
            return Err(ConnectError::Storage(error.to_string()));
        }

        match store.commit_connected_device_auth(
            workspace_id,
            auth_attempt_id,
            staged.version,
            connection_id,
            None,
        ) {
            Ok(_) => {
                self.live_device_codes
                    .lock()
                    .map_err(|_| lock_error("device code map"))?
                    .remove(auth_attempt_id);
                let mut attempts = self
                    .attempts
                    .lock()
                    .map_err(|_| lock_error("auth attempt map"))?;
                if let Some(attempt) = attempts.get_mut(auth_attempt_id) {
                    attempt.state = DeviceAuthorizationState::Authorized {
                        connection_id: connection_id.to_owned(),
                    };
                    attempt.version = staged.version.saturating_add(1);
                }
                Ok(DeviceAuthorizationState::Authorized {
                    connection_id: connection_id.to_owned(),
                })
            }
            Err(error) => {
                let _ = secret_store.remove(
                    workspace_id,
                    SecretKind::Token,
                    &storage_core::SecretRef {
                        secret_ref_id: access_ref.clone(),
                        provider_ref: format!("cleanup:{access_ref}"),
                        placement: storage_core::SecretPlacement::LocalOnly,
                    },
                );
                let _ = secret_store.remove(
                    workspace_id,
                    SecretKind::Token,
                    &storage_core::SecretRef {
                        secret_ref_id: refresh_ref.clone(),
                        provider_ref: format!("cleanup:{refresh_ref}"),
                        placement: storage_core::SecretPlacement::LocalOnly,
                    },
                );
                Err(map_store_error(error))
            }
        }
    }

    /// Startup recovery (006-T14): expire stale PENDING device AuthAttempts and
    /// remove orphan staged SecretRefs from TOKEN_CUSTODY_PENDING / CLEANUP_PENDING
    /// attempts. Never removes refs owned by a CONNECTED Connection. Never reads
    /// token bytes. Keystore remove failure retains CLEANUP_PENDING.
    pub(crate) fn recover_staged_secrets_on_startup<S: SecretStore>(
        &self,
        secret_store: &S,
    ) -> Result<StagedSecretRecoveryReport, ConnectError> {
        let store = self.connection_store.as_ref().ok_or_else(|| {
            ConnectError::Storage("Connection store is not configured for startup recovery".to_owned())
        })?;
        let expired_pending = store
            .expire_stale_pending_device_auth_attempts()
            .map_err(|error| ConnectError::Storage(error.to_string()))?;
        let targets = store
            .list_orphan_staged_secret_cleanup_targets()
            .map_err(|error| ConnectError::Storage(error.to_string()))?;
        let mut cleaned_attempts = 0_u64;
        let mut cleanup_failures = 0_u64;
        let mut removed_secret_refs = 0_u64;
        for target in targets {
            let mut remove_failed = false;
            for secret_ref_id in &target.secret_ref_ids {
                if secret_store
                    .remove(
                        &target.workspace_id,
                        SecretKind::Token,
                        &storage_core::SecretRef {
                            secret_ref_id: secret_ref_id.clone(),
                            provider_ref: format!("startup-cleanup:{secret_ref_id}"),
                            placement: storage_core::SecretPlacement::LocalOnly,
                        },
                    )
                    .is_err()
                {
                    remove_failed = true;
                } else {
                    removed_secret_refs = removed_secret_refs.saturating_add(1);
                }
            }
            if remove_failed {
                cleanup_failures = cleanup_failures.saturating_add(1);
                let _ = store.mark_auth_attempt_cleanup_pending(
                    &target.workspace_id,
                    &target.auth_attempt_id,
                    target.version,
                );
                continue;
            }
            match store.complete_orphan_staged_secret_cleanup(
                &target.workspace_id,
                &target.auth_attempt_id,
                target.version,
            ) {
                Ok(_) => cleaned_attempts = cleaned_attempts.saturating_add(1),
                Err(_) => cleanup_failures = cleanup_failures.saturating_add(1),
            }
        }
        Ok(StagedSecretRecoveryReport {
            expired_pending,
            cleaned_attempts,
            cleanup_failures,
            removed_secret_refs,
        })
    }

    /// Local disconnect: commit REVOKED + OWNER_ACTION_REQUIRED, then best-effort
    /// keystore delete. Keystore failure never reopens the Connection.
    pub(crate) fn disconnect_connection<S: SecretStore>(
        &self,
        workspace_id: &str,
        connection_id: &str,
        expected_version: u64,
        secret_store: &S,
    ) -> Result<DisconnectOutcome, ConnectError> {
        let store = self
            .connection_store
            .as_ref()
            .ok_or_else(|| ConnectError::Storage("Connection store is not configured".to_owned()))?;
        let disconnected = store
            .disconnect_connection(workspace_id, connection_id, expected_version)
            .map_err(map_disconnect_store_error)?;
        let mut keystore_cleanup_failed = false;
        for secret_ref_id in disconnected.secret_ref_ids {
            if secret_store
                .remove(
                    workspace_id,
                    SecretKind::Token,
                    &storage_core::SecretRef {
                        secret_ref_id: secret_ref_id.clone(),
                        provider_ref: format!("disconnect:{secret_ref_id}"),
                        placement: storage_core::SecretPlacement::LocalOnly,
                    },
                )
                .is_err()
            {
                keystore_cleanup_failed = true;
            }
        }
        Ok(DisconnectOutcome {
            projection: disconnected.projection,
            replayed: disconnected.replayed,
            keystore_cleanup_failed,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisconnectOutcome {
    pub projection: ConnectionProjection,
    pub replayed: bool,
    pub keystore_cleanup_failed: bool,
}

/// Counts-only startup recovery projection. Never includes SecretRef IDs or token bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedSecretRecoveryReport {
    pub expired_pending: u64,
    pub cleaned_attempts: u64,
    pub cleanup_failures: u64,
    pub removed_secret_refs: u64,
}

fn map_store_error(error: StoreError) -> ConnectError {
    match error {
        StoreError::NotFound => ConnectError::AuthAttemptNotFound,
        StoreError::Conflict { .. } => ConnectError::AuthAttemptConflict,
        other => ConnectError::Storage(other.to_string()),
    }
}

fn map_disconnect_store_error(error: StoreError) -> ConnectError {
    match error {
        StoreError::NotFound => ConnectError::ConnectionNotFound,
        StoreError::Conflict { .. } => ConnectError::ConnectionConflict,
        StoreError::Invalid(detail) => ConnectError::Storage(detail),
        other => ConnectError::Storage(other.to_string()),
    }
}

#[cfg(test)]
mod connection_service_tests {
    use super::*;

    #[test]
    fn connection_service_begin_fails_closed_without_app_client_id() {
        let service = ConnectionService::new(None).expect("construct");
        assert_eq!(
            service.begin_is_available(),
            Err(ConnectError::MissingAppClientId)
        );
        let service = ConnectionService::new(Some(String::new())).expect("construct");
        assert_eq!(
            service.begin_is_available(),
            Err(ConnectError::MissingAppClientId)
        );
    }

    #[test]
    fn connection_service_cancel_leaves_no_usable_connection() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        service
            .stage_pending_for_test("auth_attempt_1", "workspace-1")
            .expect("stage");
        assert!(!service.has_usable_connection_for_test("auth_attempt_1"));
        let state = service
            .cancel_device_authorization("workspace-1", "auth_attempt_1", 1)
            .expect("cancel");
        assert_eq!(state, DeviceAuthorizationState::Cancelled);
        assert!(!service.has_usable_connection_for_test("auth_attempt_1"));
        assert_eq!(
            service.cancel_device_authorization("workspace-1", "auth_attempt_1", 1),
            Err(ConnectError::AuthAttemptConflict)
        );
        assert_eq!(
            service.cancel_device_authorization("other-workspace", "auth_attempt_1", 2),
            Err(ConnectError::AuthAttemptNotFound)
        );
    }

    #[test]
    fn connection_service_names_only_allowlisted_device_endpoints() {
        assert_eq!(DEVICE_CODE_URL, "https://github.com/login/device/code");
        assert_eq!(
            DEVICE_TOKEN_URL,
            "https://github.com/login/oauth/access_token"
        );
        assert_eq!(VERIFICATION_URI, "https://github.com/login/device");
        assert_eq!(GITHUB_APP_PROVIDER_REF, "github.app");
    }

    #[test]
    fn connection_service_accepts_device_code_begin_and_keeps_device_code_private() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        let body = br#"{
            "device_code":"secret-device-code",
            "user_code":"ABCD-EFGH",
            "verification_uri":"https://github.com/login/device",
            "expires_in":900,
            "interval":5
        }"#;
        let view = service
            .accept_device_code_begin(
                "workspace-1",
                "principal-1",
                "auth_attempt_begin_1",
                "request-begin-1",
                body,
            )
            .expect("begin");
        assert_eq!(view.user_code, "ABCD-EFGH");
        assert_eq!(view.verification_uri, VERIFICATION_URI);
        assert_eq!(view.interval_seconds, 5);
        assert_eq!(view.version, 1);
        let encoded = format!("{view:?}");
        assert!(!encoded.contains("secret-device-code"));
        assert!(
            service
                .live_device_codes
                .lock()
                .expect("map")
                .contains_key("auth_attempt_begin_1")
        );
        service
            .cancel_device_authorization("workspace-1", "auth_attempt_begin_1", 1)
            .expect("cancel");
        assert!(
            !service
                .live_device_codes
                .lock()
                .expect("map")
                .contains_key("auth_attempt_begin_1")
        );
    }

    #[test]
    fn connection_service_refuses_foreign_verification_uri_and_malformed_device_code() {
        assert!(matches!(
            parse_device_code_response(
                br#"{"device_code":"x","user_code":"y","verification_uri":"https://evil.example/device","expires_in":900,"interval":5}"#
            ),
            Err(ConnectError::InvalidProviderResponse)
        ));
        assert!(matches!(
            parse_device_code_response(br#"{"not":"a device code"}"#),
            Err(ConnectError::InvalidProviderResponse)
        ));
        let body = device_code_request_body("Iv1.test").expect("body");
        assert!(std::str::from_utf8(&body).unwrap().contains("offline_access"));
        assert!(matches!(
            device_code_request_body(""),
            Err(ConnectError::MissingAppClientId)
        ));
    }

    #[test]
    fn connection_service_poll_without_live_device_code_fails_closed() {
        let service = ConnectionService::new(Some("Iv1.test".to_owned())).expect("construct");
        service
            .stage_pending_for_test("auth_attempt_poll_1", "workspace-1")
            .expect("stage");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let secrets = OsSecretStore;
        let result = runtime.block_on(service.poll_device_authorization(
            "workspace-1",
            "auth_attempt_poll_1",
            1,
            "connection-poll-1",
            &secrets,
        ));
        assert_eq!(result, Err(ConnectError::AuthAttemptNotFound));
        assert!(!service.has_usable_connection_for_test("auth_attempt_poll_1"));
    }

    #[test]
    fn connection_service_parses_device_token_poll_outcomes() {
        assert!(matches!(
            parse_device_token_response(br#"{"error":"authorization_pending"}"#),
            Ok(DeviceTokenPollOutcome::AuthorizationPending)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"slow_down"}"#),
            Ok(DeviceTokenPollOutcome::SlowDown)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"access_denied"}"#),
            Ok(DeviceTokenPollOutcome::Denied)
        ));
        assert!(matches!(
            parse_device_token_response(br#"{"error":"expired_token"}"#),
            Ok(DeviceTokenPollOutcome::Expired)
        ));
        let authorized = parse_device_token_response(
            br#"{"access_token":"ghu_access","refresh_token":"ghr_refresh","token_type":"bearer"}"#,
        )
        .expect("authorized");
        match authorized {
            DeviceTokenPollOutcome::Authorized {
                access_token,
                refresh_token,
            } => {
                assert_eq!(access_token.as_str(), "ghu_access");
                assert_eq!(refresh_token.as_str(), "ghr_refresh");
            }
            other => panic!("expected Authorized, got {other:?}"),
        }
        assert!(matches!(
            parse_device_token_response(br#"{"access_token":"only-access"}"#),
            Err(ConnectError::InvalidProviderResponse)
        ));
    }

    #[test]
    fn connection_service_finalizes_authorized_tokens_into_connected_connection() {
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use storage_core::{BlobPurpose, SecretPlacement, SecretRef};
        use storage_sqlite::{
            FileBlobStore, SqliteConfig, SqliteWorkspaceStore, WorkspaceBlobKey,
            WorkspaceBlobKeyProvider,
        };

        #[derive(Default)]
        struct MemorySecrets {
            values: Mutex<HashMap<String, zeroize::Zeroizing<Vec<u8>>>>,
        }
        impl SecretStore for MemorySecrets {
            fn write(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let id = format!("secret_{}", "d".repeat(64));
                self.write_at(workspace_id, secret_kind, &id, secret_bytes)
            }
            fn write_idempotent(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref_id: &str,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let key = format!("{workspace_id}|{secret_kind:?}|{secret_ref_id}");
                self.values
                    .lock()
                    .expect("lock")
                    .insert(key, zeroize::Zeroizing::new(secret_bytes.to_vec()));
                secret_bytes.fill(0);
                Ok(SecretRef {
                    secret_ref_id: secret_ref_id.to_owned(),
                    provider_ref: format!("memory:{secret_ref_id}"),
                    placement: SecretPlacement::LocalOnly,
                })
            }
            fn remove(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref: &SecretRef,
            ) -> Result<(), StoreError> {
                let key = format!(
                    "{workspace_id}|{secret_kind:?}|{}",
                    secret_ref.secret_ref_id
                );
                self.values.lock().expect("lock").remove(&key);
                Ok(())
            }
        }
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
                    return Err(StoreError::Blob("unknown key".to_owned()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("temp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("mode");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([7_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: std::time::Duration::from_secs(5),
            },
        )
        .expect("open");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-finalize-1".to_owned(),
                name: "Finalize".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-finalize-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-finalize".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store);
        let service = ConnectionService::new_with_store(
            Some("Iv1.test".to_owned()),
            connections,
        )
        .expect("service");
        service
            .stage_pending_device_auth(
                "workspace-finalize-1",
                "principal-1",
                "auth_attempt_finalize_1",
                "request-finalize-1",
                "2099-01-01T00:00:00Z",
            )
            .expect("stage");
        let secrets = MemorySecrets::default();
        let mut access = b"ghu_access_token_bytes".to_vec();
        let mut refresh = b"ghr_refresh_token_bytes".to_vec();
        let state = service
            .finalize_authorized_device_tokens(
                &secrets,
                "workspace-finalize-1",
                "auth_attempt_finalize_1",
                1,
                "connection-finalize-1",
                &mut access,
                &mut refresh,
            )
            .expect("finalize");
        assert!(access.iter().all(|b| *b == 0));
        assert!(refresh.iter().all(|b| *b == 0));
        assert_eq!(
            state,
            DeviceAuthorizationState::Authorized {
                connection_id: "connection-finalize-1".to_owned()
            }
        );
        assert!(service.has_usable_durable_connection_for_test(
            "workspace-finalize-1",
            "connection-finalize-1"
        ));
        assert_eq!(secrets.values.lock().expect("lock").len(), 2);
    }

    #[test]
    fn connection_service_startup_recovery_removes_orphan_staged_refs_and_keeps_connected() {
        use domain_workspace::{CreateWorkspace, WorkspaceService};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use storage_core::{BlobPurpose, SecretPlacement, SecretRef};
        use storage_sqlite::{
            AuthAttemptPurpose, AuthAttemptRecord, AuthAttemptState, FileBlobStore, SqliteConfig,
            SqliteWorkspaceStore, WorkspaceBlobKey, WorkspaceBlobKeyProvider,
        };

        #[derive(Default)]
        struct MemorySecrets {
            values: Mutex<HashMap<String, zeroize::Zeroizing<Vec<u8>>>>,
        }
        impl SecretStore for MemorySecrets {
            fn write(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let id = format!("secret_{}", "e".repeat(64));
                self.write_at(workspace_id, secret_kind, &id, secret_bytes)
            }
            fn write_idempotent(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref_id: &str,
                secret_bytes: &mut [u8],
            ) -> Result<SecretRef, StoreError> {
                let key = format!("{workspace_id}|{secret_kind:?}|{secret_ref_id}");
                self.values
                    .lock()
                    .expect("lock")
                    .insert(key, zeroize::Zeroizing::new(secret_bytes.to_vec()));
                secret_bytes.fill(0);
                Ok(SecretRef {
                    secret_ref_id: secret_ref_id.to_owned(),
                    provider_ref: format!("memory:{secret_ref_id}"),
                    placement: SecretPlacement::LocalOnly,
                })
            }
            fn remove(
                &self,
                workspace_id: &str,
                secret_kind: SecretKind,
                secret_ref: &SecretRef,
            ) -> Result<(), StoreError> {
                let key = format!(
                    "{workspace_id}|{secret_kind:?}|{}",
                    secret_ref.secret_ref_id
                );
                self.values.lock().expect("lock").remove(&key);
                Ok(())
            }
        }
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
                    return Err(StoreError::Blob("unknown key".to_owned()));
                }
                self.current_key(workspace_id, purpose)
            }
        }

        let directory = tempfile::tempdir().expect("temp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                .expect("mode");
        }
        let store = SqliteWorkspaceStore::open(
            directory.path().join("state").join("state.sqlite3"),
            Arc::new(FileBlobStore::new(
                directory.path().join("blobs"),
                TestKeys([9_u8; 32]),
            )),
            SqliteConfig {
                writer_queue_capacity: 8,
                busy_timeout: std::time::Duration::from_secs(5),
            },
        )
        .expect("open");
        WorkspaceService::new(store.clone())
            .create(CreateWorkspace {
                workspace_id: "workspace-recovery-1".to_owned(),
                name: "Recovery".to_owned(),
                owner_principal_id: "principal-1".to_owned(),
                event: domain_workspace::EventContext {
                    event_id: "event-recovery-1".to_owned(),
                    origin_runtime_id: "runtime-local".to_owned(),
                    hlc_timestamp: "2026-11-29T00:00:00Z".to_owned(),
                    correlation_id: "correlation-recovery".to_owned(),
                    causation_id: None,
                    recorded_at: "2026-11-29T00:00:00Z".to_owned(),
                },
            })
            .expect("workspace");
        let connections = SqliteConnectionStore::new(store.clone());
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_orphan_recovery".to_owned(),
                workspace_id: "workspace-recovery-1".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-orphan-recovery".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("orphan pending");
        let orphan_access = format!("secret_{}", "1".repeat(64));
        let orphan_refresh = format!("secret_{}", "2".repeat(64));
        connections
            .stage_token_custody_pending(
                "workspace-recovery-1",
                "auth_attempt_orphan_recovery",
                1,
                &orphan_access,
                &orphan_refresh,
            )
            .expect("stage orphan");
        connections
            .insert_pending_device_auth(AuthAttemptRecord {
                auth_attempt_id: "auth_attempt_stale_pending".to_owned(),
                workspace_id: "workspace-recovery-1".to_owned(),
                principal_id: "principal-1".to_owned(),
                provider_ref: "github.app".to_owned(),
                purpose: AuthAttemptPurpose::DeviceAuth,
                connection_id: None,
                state: AuthAttemptState::Pending,
                expires_at: "2099-01-01T00:00:00Z".to_owned(),
                version: 1,
                request_id: "request-stale-pending".to_owned(),
                access_secret_ref_id: None,
                refresh_secret_ref_id: None,
            })
            .expect("stale pending");

        let service = ConnectionService::new_with_store(
            Some("Iv1.test".to_owned()),
            SqliteConnectionStore::new(store),
        )
        .expect("service");
        // Commit a usable Connection through finalize so recovery must keep its refs.
        service
            .stage_pending_device_auth(
                "workspace-recovery-1",
                "principal-1",
                "auth_attempt_connected_recovery",
                "request-connected-recovery",
                "2099-01-01T00:00:00Z",
            )
            .expect("stage connected");
        let secrets = MemorySecrets::default();
        let mut access = b"connected-access".to_vec();
        let mut refresh = b"connected-refresh".to_vec();
        service
            .finalize_authorized_device_tokens(
                &secrets,
                "workspace-recovery-1",
                "auth_attempt_connected_recovery",
                1,
                "connection-recovery-1",
                &mut access,
                &mut refresh,
            )
            .expect("finalize connected");
        // Seed orphan keyring slots that never transferred to a Connection.
        let mut orphan_a = b"orphan-access".to_vec();
        let mut orphan_b = b"orphan-refresh".to_vec();
        secrets
            .write_at(
                "workspace-recovery-1",
                SecretKind::Token,
                &orphan_access,
                &mut orphan_a,
            )
            .expect("seed orphan access");
        secrets
            .write_at(
                "workspace-recovery-1",
                SecretKind::Token,
                &orphan_refresh,
                &mut orphan_b,
            )
            .expect("seed orphan refresh");
        assert_eq!(secrets.values.lock().expect("lock").len(), 4);

        let report = service
            .recover_staged_secrets_on_startup(&secrets)
            .expect("recover");
        assert_eq!(report.expired_pending, 1);
        assert_eq!(report.cleaned_attempts, 1);
        assert_eq!(report.cleanup_failures, 0);
        assert_eq!(report.removed_secret_refs, 2);
        assert_eq!(secrets.values.lock().expect("lock").len(), 2);
        assert!(service.has_usable_durable_connection_for_test(
            "workspace-recovery-1",
            "connection-recovery-1"
        ));
        // Counts-only report: no opaque SecretRef ids (secret_<64 hex>) appear.
        let encoded = format!("{report:?}");
        assert!(!encoded.contains("secret_1"));
        assert!(!encoded.contains("secret_2"));
        assert!(!encoded.contains(&orphan_access));
        assert!(!encoded.contains(&orphan_refresh));
    }
}
