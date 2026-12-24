//! Durable Trust approval records and the local write-only SecretStore adapter.
//!
//! Approval resolution records an owner's one-time decision. It does not consume
//! that decision, issue a CapabilityGrant or SecretLease, or admit an Effect.
//! SecretStore writes and removes return only opaque references. Credential byte
//! resolution lives on [`SecretResolver`] for the daemon Connection broker only.

use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use keyring::Entry;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, mpsc};
use storage_core::{
    ApprovalCursor, ApprovalDecision, ApprovalPage, ApprovalPageRequest, ApprovalRecord,
    ApprovalStore, CORE_FILE_REPLACE_CAPABILITY_DIGEST, CORE_FILE_REPLACE_CAPABILITY_ID,
    CORE_FILE_REPLACE_CAPABILITY_SOURCE, CapabilityGrantRecord, CapabilityGrantRevocationCommit,
    CapabilityGrantScope, CapabilityGrantStatus, CapabilityGrantStore, CommittedApproval,
    CommittedCapabilityGrant, CommittedCapabilityGrantRevocation, CommittedSecretLease,
    IssueAttemptFileWriteGrantCommit, IssueCapabilityGrantCommit, IssueSecretLeaseCommit,
    RequestApprovalCommit, ResolveApprovalCommit, RevokeSecretLeaseCommit, SecretKind,
    SecretLeaseRecord, SecretLeaseStore, SecretPlacement, SecretRef, SecretStore, StoreError,
};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use zeroize::{Zeroize, Zeroizing};

const MAX_APPROVAL_ID_BYTES: usize = 512;
const MAX_PRINCIPAL_ID_BYTES: usize = 512;
const MAX_REQUEST_ID_BYTES: usize = 200;
const MAX_APPROVAL_TEXT_BYTES: usize = 16_384;
const MAX_APPROVAL_TARGET_DEPTH: usize = 8;
const MAX_APPROVAL_TARGET_COLLECTION_ITEMS: usize = 64;
const SECRET_KEYRING_SERVICE: &str = "com.litecow.secret-store";
const MAX_SECRET_BYTES: usize = 48 * 1024;
const MAX_FILE_WRITE_BYTES: u64 = 1024 * 1024;
const FILE_WRITE_GRANT_TTL_SECONDS: i64 = 300;
const CORE_TRUST_PRINCIPAL_ID: &str = "litecowork.core.trust";

trait SecretCredentialBackend: Send + Sync {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, StoreError>;
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), StoreError>;
    fn remove_secret(&self, account: &str) -> Result<(), StoreError>;
}

#[derive(Clone, Copy, Debug, Default)]
struct OsSecretCredentialBackend;

impl SecretCredentialBackend for OsSecretCredentialBackend {
    fn get_secret(&self, account: &str) -> Result<Option<Zeroizing<String>>, StoreError> {
        let entry = secret_keyring_entry(account).map_err(|_| secret_store_error())?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(secret_store_error()),
        }
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), StoreError> {
        let entry = secret_keyring_entry(account).map_err(|_| secret_store_error())?;
        entry.set_password(secret).map_err(|_| secret_store_error())
    }

    fn remove_secret(&self, account: &str) -> Result<(), StoreError> {
        let entry = secret_keyring_entry(account).map_err(|_| secret_store_error())?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(secret_store_error()),
        }
    }
}

/// Whether the local OS credential store answered a non-secret probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeystoreAvailability {
    Available,
    Unavailable,
}

/// Local OS-keychain SecretStore. Public surface is write/remove and opaque refs.
/// Byte resolution is only through [`SecretResolver`] for ConnectionSecretBroker.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsSecretStore;

impl OsSecretStore {
    /// Probes whether the OS credential store can be contacted. Does not write
    /// durable credentials and never returns secret material.
    pub fn probe_availability(&self) -> KeystoreAvailability {
        probe_keystore_availability_with(&OsSecretCredentialBackend)
    }
}

impl SecretStore for OsSecretStore {
    fn write(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_bytes: &mut [u8],
    ) -> Result<SecretRef, StoreError> {
        write_secret_with(
            &OsSecretCredentialBackend,
            workspace_id,
            secret_kind,
            secret_bytes,
        )
    }

    fn write_idempotent(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref_id: &str,
        secret_bytes: &mut [u8],
    ) -> Result<SecretRef, StoreError> {
        write_secret_at_with(
            &OsSecretCredentialBackend,
            workspace_id,
            secret_kind,
            secret_ref_id,
            secret_bytes,
        )
    }

    fn remove(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &SecretRef,
    ) -> Result<(), StoreError> {
        remove_secret_with(
            &OsSecretCredentialBackend,
            workspace_id,
            secret_kind,
            secret_ref,
        )
    }
}

/// Daemon-private resolve port. Secret bytes exist only inside `with_secret` and
/// are zeroized before return. Do not expose this trait through Operator or Tauri.
/// Intentionally not dyn-compatible: keep generics so callers never need a
/// byte-returning object-safe shim.
pub trait SecretResolver: Send + Sync {
    fn with_secret<T, F>(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &SecretRef,
        f: F,
    ) -> Result<T, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<T, StoreError>;
}

impl SecretResolver for OsSecretStore {
    fn with_secret<T, F>(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &SecretRef,
        f: F,
    ) -> Result<T, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<T, StoreError>,
    {
        resolve_secret_with(
            &OsSecretCredentialBackend,
            workspace_id,
            secret_kind,
            secret_ref,
            f,
        )
    }
}

impl<R: SecretResolver + ?Sized> SecretResolver for Arc<R> {
    fn with_secret<T, F>(
        &self,
        workspace_id: &str,
        secret_kind: SecretKind,
        secret_ref: &SecretRef,
        f: F,
    ) -> Result<T, StoreError>
    where
        F: FnOnce(&[u8]) -> Result<T, StoreError>,
    {
        (**self).with_secret(workspace_id, secret_kind, secret_ref, f)
    }
}

fn write_secret_with(
    backend: &impl SecretCredentialBackend,
    workspace_id: &str,
    secret_kind: SecretKind,
    secret_bytes: &mut [u8],
) -> Result<SecretRef, StoreError> {
    // Own the caller's mutable buffer immediately so every return path zeroizes
    // it, including invalid scope/kind/size and keychain errors.
    let secret = Zeroizing::new(secret_bytes.to_vec());
    secret_bytes.zeroize();
    validate_secret_scope(workspace_id, secret.len())?;
    let mut secret_ref_random = Zeroizing::new([0_u8; 32]);
    getrandom::fill(secret_ref_random.as_mut()).map_err(|_| {
        StoreError::Blob("OS SecretStore could not allocate a reference".to_owned())
    })?;
    let secret_ref_id = format!("secret_{}", hex::encode(secret_ref_random.as_ref()));
    let account_hash = secret_account_hash(workspace_id, secret_kind, &secret_ref_id);
    let account = format!("v1:{account_hash}");
    let provider_ref = format!("os-keyring:v1:{account_hash}");
    let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(secret.as_slice()));
    if let Err(error) = backend.set_secret(&account, encoded.as_str()) {
        let _ = backend.remove_secret(&account);
        return Err(error);
    }
    Ok(SecretRef {
        secret_ref_id,
        provider_ref,
        placement: SecretPlacement::LocalOnly,
    })
}

fn write_secret_at_with(
    backend: &impl SecretCredentialBackend,
    workspace_id: &str,
    secret_kind: SecretKind,
    secret_ref_id: &str,
    secret_bytes: &mut [u8],
) -> Result<SecretRef, StoreError> {
    let secret = Zeroizing::new(secret_bytes.to_vec());
    secret_bytes.zeroize();
    validate_secret_scope(workspace_id, secret.len())?;
    storage_core::validate_secret_ref_id(secret_ref_id)?;
    let account_hash = secret_account_hash(workspace_id, secret_kind, secret_ref_id);
    let account = format!("v1:{account_hash}");
    let provider_ref = format!("os-keyring:v1:{account_hash}");
    let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(secret.as_slice()));
    match backend.get_secret(&account)? {
        Some(existing) if existing.as_str() == encoded.as_str() => {
            return Ok(SecretRef {
                secret_ref_id: secret_ref_id.to_owned(),
                provider_ref,
                placement: SecretPlacement::LocalOnly,
            });
        }
        Some(_) => {
            return Err(StoreError::Integrity(
                "preallocated SecretRef already contains different keyring content".to_owned(),
            ));
        }
        None => {}
    }
    // Do not delete after an error. OS keyring APIs can report failure after the
    // entry was committed; the durable caller receipt will retry this exact ref,
    // and the next get_secret comparison will reconcile the ambiguous result.
    backend.set_secret(&account, encoded.as_str())?;
    Ok(SecretRef {
        secret_ref_id: secret_ref_id.to_owned(),
        provider_ref,
        placement: SecretPlacement::LocalOnly,
    })
}

fn remove_secret_with(
    backend: &impl SecretCredentialBackend,
    workspace_id: &str,
    secret_kind: SecretKind,
    secret_ref: &SecretRef,
) -> Result<(), StoreError> {
    let account = validated_secret_account(workspace_id, secret_kind, secret_ref)?;
    backend.remove_secret(&account)
}

fn resolve_secret_with<T, F>(
    backend: &impl SecretCredentialBackend,
    workspace_id: &str,
    secret_kind: SecretKind,
    secret_ref: &SecretRef,
    f: F,
) -> Result<T, StoreError>
where
    F: FnOnce(&[u8]) -> Result<T, StoreError>,
{
    let account = validated_secret_account(workspace_id, secret_kind, secret_ref)?;
    let encoded = backend.get_secret(&account)?.ok_or(StoreError::NotFound)?;
    let mut decoded = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(encoded.as_bytes())
            .map_err(|_| StoreError::Integrity("SecretRef keyring value is not valid".to_owned()))?,
    );
    let result = f(decoded.as_slice());
    decoded.zeroize();
    result
}

fn validated_secret_account(
    workspace_id: &str,
    secret_kind: SecretKind,
    secret_ref: &SecretRef,
) -> Result<String, StoreError> {
    if workspace_id.trim().is_empty()
        || workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || workspace_id.chars().any(char::is_control)
    {
        return Err(StoreError::Invalid(
            "SecretStore workspace scope is invalid".to_owned(),
        ));
    }
    storage_core::validate_secret_ref_id(&secret_ref.secret_ref_id)?;
    if secret_ref.placement != SecretPlacement::LocalOnly {
        return Err(StoreError::Invalid(
            "only LOCAL_ONLY SecretRefs are managed by the OS SecretStore".to_owned(),
        ));
    }
    let account_hash = secret_account_hash(workspace_id, secret_kind, &secret_ref.secret_ref_id);
    let expected_provider_ref = format!("os-keyring:v1:{account_hash}");
    if secret_ref.provider_ref != expected_provider_ref {
        return Err(StoreError::Invalid(
            "SecretRef provider_ref does not match workspace and kind scope".to_owned(),
        ));
    }
    Ok(format!("v1:{account_hash}"))
}

fn probe_keystore_availability_with(
    backend: &impl SecretCredentialBackend,
) -> KeystoreAvailability {
    match backend.get_secret("v1:litecowork-keystore-probe") {
        Ok(_) => KeystoreAvailability::Available,
        Err(_) => KeystoreAvailability::Unavailable,
    }
}

fn validate_secret_scope(workspace_id: &str, secret_bytes: usize) -> Result<(), StoreError> {
    if workspace_id.trim().is_empty()
        || workspace_id.len() > MAX_PRINCIPAL_ID_BYTES
        || workspace_id.chars().any(char::is_control)
        || secret_bytes == 0
        || secret_bytes > MAX_SECRET_BYTES
    {
        return Err(StoreError::Invalid(
            "SecretStore input scope, kind, or size is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn secret_account_hash(workspace_id: &str, secret_kind: SecretKind, secret_ref_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"litecowork-secret-store-v1\0");
    let kind = match secret_kind {
        SecretKind::ApiKey => "API_KEY",
        SecretKind::Token => "TOKEN",
        SecretKind::Password => "PASSWORD",
        SecretKind::Other => "OTHER",
    };
    for part in [
        workspace_id.as_bytes(),
        kind.as_bytes(),
        secret_ref_id.as_bytes(),
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    hex::encode(digest.finalize())
}

fn secret_keyring_entry(account: &str) -> Result<Entry, keyring::Error> {
    #[cfg(target_os = "linux")]
    {
        let credential = keyring::secret_service::SsCredential::new_with_target(
            None,
            SECRET_KEYRING_SERVICE,
            account,
        )?;
        Ok(Entry::new_with_credential(Box::new(credential)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Entry::new(SECRET_KEYRING_SERVICE, account)
    }
}

fn secret_store_error() -> StoreError {
    StoreError::Blob("OS SecretStore is unavailable or rejected the write".to_owned())
}

#[derive(Clone)]
pub struct SqliteApprovalStore {
    store: SqliteWorkspaceStore,
}

impl SqliteApprovalStore {
    pub fn new(store: SqliteWorkspaceStore) -> Self {
        Self { store }
    }

    /// Needs You → golden-write settle: find an APPROVED Approval whose
    /// `action_digest` exactly matches the broker digest for this Workspace.
    /// Returns the approval_id only (never secret material).
    pub fn find_approved_by_action_digest(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        action_digest: &str,
    ) -> Result<Option<String>, StoreError> {
        for (name, value) in [
            ("owner principal ID", owner_principal_id),
            ("Workspace ID", workspace_id),
            ("action digest", action_digest),
        ] {
            if value.trim().is_empty()
                || value.len() > MAX_APPROVAL_ID_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(StoreError::Invalid(format!("{name} is malformed")));
            }
        }
        if !valid_sha256(action_digest) {
            return Err(StoreError::Invalid(
                "action digest must be sha256:<64 lowercase hex>".to_owned(),
            ));
        }
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let digest = action_digest.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let approval_id: Option<String> = tx
                .query_row(
                    "SELECT a.approval_id
                     FROM approvals a
                     JOIN tasks t ON t.task_id = a.task_id
                     WHERE t.workspace_id = ?1
                       AND a.action_digest = ?2
                       AND a.status = 'APPROVED'
                       AND NOT EXISTS (
                           SELECT 1 FROM approval_uses u WHERE u.approval_id = a.approval_id
                       )
                       AND NOT EXISTS (
                           SELECT 1 FROM request_dedup d
                           WHERE d.principal_id = 'golden-write-approval'
                             AND d.request_id = a.approval_id
                       )
                     ORDER BY a.approval_id ASC
                     LIMIT 1",
                    params![workspace, digest],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(approval_id)
        })
    }

    /// Same selection as `find_approved_by_action_digest`, returning the full
    /// record so callers can bind Task/Attempt-scoped admission authority.
    pub fn find_approved_context_by_action_digest(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        action_digest: &str,
    ) -> Result<Option<(String, String, Option<String>)>, StoreError> {
        for (name, value) in [
            ("owner principal ID", owner_principal_id),
            ("Workspace ID", workspace_id),
            ("action digest", action_digest),
        ] {
            if value.trim().is_empty()
                || value.len() > MAX_APPROVAL_ID_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(StoreError::Invalid(format!("{name} is malformed")));
            }
        }
        if !valid_sha256(action_digest) {
            return Err(StoreError::Invalid(
                "action digest must be sha256:<64 lowercase hex>".to_owned(),
            ));
        }
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let digest = action_digest.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let approval_id: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT a.approval_id, a.task_id, a.requested_by_attempt
                     FROM approvals a
                     JOIN tasks t ON t.task_id = a.task_id
                     WHERE t.workspace_id = ?1
                       AND a.action_digest = ?2
                       AND a.status = 'APPROVED'
                       AND NOT EXISTS (
                           SELECT 1 FROM approval_uses u WHERE u.approval_id = a.approval_id
                       )
                       AND NOT EXISTS (
                           SELECT 1 FROM request_dedup d
                           WHERE d.principal_id = 'golden-write-approval'
                             AND d.request_id = a.approval_id
                       )
                     ORDER BY a.approval_id ASC
                     LIMIT 1",
                    params![workspace, digest],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            let record = approval_id;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    /// Find an unconsumed APPROVED attempt-scoped golden-write approval by
    /// the dispatch-bound target digest. Returns
    /// `(approval_id, task_id, requested_by_attempt)`.
    pub fn find_approved_attempt_golden_write_context(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        kind: &str,
        target_digest: &str,
    ) -> Result<Option<(String, String, String)>, StoreError> {
        for (name, value) in [
            ("owner principal ID", owner_principal_id),
            ("Workspace ID", workspace_id),
            ("approval kind", kind),
        ] {
            if value.trim().is_empty()
                || value.len() > MAX_APPROVAL_ID_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(StoreError::Invalid(format!("{name} is malformed")));
            }
        }
        if !valid_sha256(target_digest) {
            return Err(StoreError::Invalid(
                "target digest must be sha256:<64 lowercase hex>".to_owned(),
            ));
        }
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let kind = kind.to_owned();
        let target_digest = target_digest.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let row: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT a.approval_id, a.task_id, a.requested_by_attempt
                     FROM approvals a
                     JOIN tasks t ON t.task_id = a.task_id
                     WHERE t.workspace_id = ?1
                       AND a.kind = ?2
                       AND a.status = 'APPROVED'
                       AND a.requested_by_attempt IS NOT NULL
                       AND json_extract(a.target_ref_json, '$.target_digest') = ?3
                       AND NOT EXISTS (
                           SELECT 1 FROM approval_uses u WHERE u.approval_id = a.approval_id
                       )
                       AND NOT EXISTS (
                           SELECT 1 FROM request_dedup d
                           WHERE d.principal_id = 'golden-write-approval'
                             AND d.request_id = a.approval_id
                       )
                     ORDER BY a.approval_id ASC
                     LIMIT 1",
                    params![workspace, kind, target_digest],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(map_database_error)?;
            tx.commit().map_err(map_database_error)?;
            Ok(row)
        })
    }

    /// Atomically claims a single-use `APPROVED` approval for a brokered golden-write
    /// action digest under `Idempotency-Key` deduplication. Prevents unlimited approval
    /// replay and duplicate external side effects across retries and daemon restarts.
    pub fn claim_approved_golden_write(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        action_digest: &str,
        request_id: &str,
        now: &str,
    ) -> Result<Option<String>, StoreError> {
        for (name, value) in [
            ("owner principal ID", owner_principal_id),
            ("Workspace ID", workspace_id),
            ("action digest", action_digest),
            ("request ID", request_id),
            ("timestamp", now),
        ] {
            if value.trim().is_empty()
                || value.len() > MAX_APPROVAL_ID_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(StoreError::Invalid(format!("{name} is malformed")));
            }
        }
        if !valid_sha256(action_digest) {
            return Err(StoreError::Invalid(
                "action digest must be sha256:<64 lowercase hex>".to_owned(),
            ));
        }
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let digest = action_digest.to_owned();
        let dedup_request_id = format!("golden-write:{request_id}");
        let claimed_at = now.to_owned();
        self.run_trust(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;

            // Enforce principal-scoped Idempotency-Key deduplication first.
            let existing_digest: Option<String> = tx
                .query_row(
                    "SELECT request_digest FROM request_dedup
                     WHERE principal_id = ?1 AND request_id = ?2",
                    params![owner, dedup_request_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;
            if let Some(previous_digest) = existing_digest {
                if previous_digest != digest {
                    return Err(StoreError::IdempotencyConflict);
                }
                return Err(StoreError::Invalid("APPROVAL_ALREADY_CONSUMED".to_owned()));
            }

            // Locate an unconsumed, unexpired APPROVED approval for this action digest.
            let approval_id: Option<String> = tx
                .query_row(
                    "SELECT a.approval_id
                     FROM approvals a
                     JOIN tasks t ON t.task_id = a.task_id
                     WHERE t.workspace_id = ?1
                       AND a.action_digest = ?2
                       AND a.status = 'APPROVED'
                       AND (a.expires_at IS NULL OR a.expires_at > ?3)
                       AND NOT EXISTS (
                           SELECT 1 FROM approval_uses u WHERE u.approval_id = a.approval_id
                       )
                       AND NOT EXISTS (
                           SELECT 1 FROM request_dedup d
                           WHERE d.principal_id = 'golden-write-approval'
                             AND d.request_id = a.approval_id
                       )
                     ORDER BY a.approval_id ASC
                     LIMIT 1",
                    params![workspace, digest, claimed_at],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_database_error)?;

            let Some(approval_id) = approval_id else {
                // Distinguish an already-consumed approval from a missing approval.
                let consumed_exists: Option<String> = tx
                    .query_row(
                        "SELECT a.approval_id
                         FROM approvals a
                         JOIN tasks t ON t.task_id = a.task_id
                         WHERE t.workspace_id = ?1
                           AND a.action_digest = ?2
                           AND a.status = 'APPROVED'
                         LIMIT 1",
                        params![workspace, digest],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(map_database_error)?;
                if consumed_exists.is_some() {
                    return Err(StoreError::Invalid("APPROVAL_ALREADY_CONSUMED".to_owned()));
                }
                return Ok(None);
            };

            tx.execute(
                "INSERT INTO request_dedup(principal_id, request_id, request_digest, created_at)
                 VALUES(?1, ?2, ?3, ?4)",
                params![owner, dedup_request_id, digest, claimed_at],
            )
            .map_err(map_database_error)?;
            tx.execute(
                "INSERT INTO request_dedup(principal_id, request_id, request_digest, created_at)
                 VALUES('golden-write-approval', ?1, ?2, ?3)",
                params![approval_id, digest, claimed_at],
            )
            .map_err(map_database_error)?;

            tx.commit().map_err(map_database_error)?;
            Ok(Some(approval_id))
        })
    }

    fn run_trust<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let (reply, receive) = mpsc::channel();
        self.store.execute_command(
            Command::Operation {
                operation: Box::new(move |connection| {
                    let _ = reply.send(operation(connection));
                }),
            },
            receive,
        )
    }
}

impl ApprovalStore for SqliteApprovalStore {
    fn request_approval(
        &self,
        mut command: RequestApprovalCommit,
    ) -> Result<CommittedApproval, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        command.approval.requested_at = canonicalize_utc_timestamp(&command.approval.requested_at)?;
        if let Some(expires_at) = command.approval.expires_at.as_mut() {
            *expires_at = canonicalize_utc_timestamp(expires_at)?;
        }
        validate_request_command(&command)?;

        let replay = self.run_trust({
            let command = command.clone();
            move |connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                authorize_owner(
                    &tx,
                    &command.workspace_id,
                    &command.actor.owner_principal_id,
                )?;
                let replay = find_request_replay(&tx, &command)?;
                tx.commit().map_err(map_database_error)?;
                Ok(replay)
            }
        })?;
        if let Some(replay) = replay {
            return Ok(replay);
        }

        let state_ref = put_approval_state(&self.store, &command.workspace_id, &command.approval)?;
        self.run_trust(move |connection| request_transaction(connection, command, state_ref))
    }

    fn get_approval(
        &self,
        owner_principal_id: &str,
        workspace_id: &str,
        approval_id: &str,
    ) -> Result<Option<ApprovalRecord>, StoreError> {
        for (name, value) in [
            ("owner principal ID", owner_principal_id),
            ("Workspace ID", workspace_id),
            ("Approval ID", approval_id),
        ] {
            if value.trim().is_empty()
                || value.len() > MAX_APPROVAL_ID_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(StoreError::Invalid(format!("{name} is malformed")));
            }
        }
        let owner = owner_principal_id.to_owned();
        let workspace = workspace_id.to_owned();
        let approval = approval_id.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &owner)?;
            let record = load_approval(&tx, &workspace, &approval)?;
            tx.commit().map_err(map_database_error)?;
            Ok(record)
        })
    }

    fn list_approvals_page(
        &self,
        owner_principal_id: &str,
        request: ApprovalPageRequest,
    ) -> Result<ApprovalPage, StoreError> {
        validate_approval_page_request(owner_principal_id, &request)?;
        let owner = owner_principal_id.to_owned();
        self.run_trust(move |connection| {
            let tx = connection.transaction().map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &owner)?;

            let (after_requested_at, after_approval_id) = request
                .cursor
                .as_ref()
                .map(|cursor| {
                    (
                        Some(cursor.after_requested_at.as_str()),
                        Some(cursor.after_approval_id.as_str()),
                    )
                })
                .unwrap_or((None, None));
            let query_limit = request
                .limit
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("Approval page limit is invalid".into()))?;
            let query_limit = i64::try_from(query_limit)
                .map_err(|_| StoreError::Invalid("Approval page limit is invalid".into()))?;
            let keys = {
                let mut statement = tx
                    .prepare(
                        "SELECT a.approval_id,a.requested_at \
                         FROM approvals a JOIN tasks t ON t.task_id=a.task_id \
                         WHERE t.workspace_id=?1 AND (?2 IS NULL OR a.status=?2) \
                           AND (?3 IS NULL OR a.requested_at < ?3 \
                             OR (a.requested_at = ?3 AND a.approval_id < ?4)) \
                         ORDER BY a.requested_at DESC,a.approval_id DESC LIMIT ?5",
                    )
                    .map_err(map_database_error)?;
                statement
                    .query_map(
                        params![
                            request.workspace_id,
                            request.status,
                            after_requested_at,
                            after_approval_id,
                            query_limit,
                        ],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .map_err(map_database_error)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_database_error)?
            };
            let has_more = keys.len() > request.limit;
            let mut keys = keys;
            if has_more {
                keys.pop();
            }
            let mut items = Vec::with_capacity(keys.len());
            for (approval_id, _) in &keys {
                let record =
                    load_approval(&tx, &request.workspace_id, approval_id)?.ok_or_else(|| {
                        StoreError::Integrity(
                            "Approval disappeared during its page read".to_owned(),
                        )
                    })?;
                items.push(record);
            }
            let next_cursor = if has_more {
                keys.last()
                    .map(
                        |(approval_id, requested_at)| -> Result<ApprovalCursor, StoreError> {
                            Ok(ApprovalCursor {
                                workspace_id: request.workspace_id.clone(),
                                status: request.status.clone(),
                                limit: request.limit,
                                // Preserve the exact stored key used by SQLite's lexical
                                // page ordering; normalizing equivalent RFC3339 spellings
                                // could skip rows that share this timestamp.
                                after_requested_at: requested_at.clone(),
                                after_approval_id: approval_id.clone(),
                            })
                        },
                    )
                    .transpose()?
            } else {
                None
            };
            tx.commit().map_err(map_database_error)?;
            Ok(ApprovalPage { items, next_cursor })
        })
    }

    fn resolve_approval(
        &self,
        mut command: ResolveApprovalCommit,
    ) -> Result<CommittedApproval, StoreError> {
        command.event.recorded_at = canonicalize_utc_timestamp(&command.event.recorded_at)?;
        validate_command(&command)?;

        let approval = self.run_trust({
            let command = command.clone();
            move |connection| {
                let tx = connection.transaction().map_err(map_database_error)?;
                authorize_owner(
                    &tx,
                    &command.workspace_id,
                    &command.actor.owner_principal_id,
                )?;
                let prior = find_replay(&tx, &command)?;
                let current = if prior.is_none() {
                    Some(
                        load_approval(&tx, &command.workspace_id, &command.approval_id)?
                            .ok_or(StoreError::NotFound)?,
                    )
                } else {
                    None
                };
                tx.commit().map_err(map_database_error)?;
                if let Some(prior) = prior {
                    return Ok(ReadApproval::Replay(prior));
                }
                Ok(ReadApproval::Current(current.ok_or(StoreError::NotFound)?))
            }
        })?;
        let current = match approval {
            ReadApproval::Replay(prior) => return Ok(prior),
            ReadApproval::Current(current) => current,
        };
        if current.version != command.expected_version {
            return Err(StoreError::Conflict {
                expected: Some(command.expected_version),
                actual: Some(current.version),
            });
        }
        if current.status != "PENDING" {
            return Err(StoreError::Invalid(
                "only a pending Approval can be resolved".to_owned(),
            ));
        }
        if !assurance_satisfies(&command.actor.assurance_level, &current.required_assurance) {
            return Err(StoreError::Invalid(
                "authenticated actor assurance is insufficient for this Approval".to_owned(),
            ));
        }
        if current
            .expires_at
            .as_deref()
            .is_some_and(|expires_at| expires_at <= command.event.recorded_at.as_str())
        {
            return Err(StoreError::Invalid(
                "expired Approval cannot be resolved".to_owned(),
            ));
        }
        if command
            .confirmation_digest
            .as_deref()
            .is_some_and(|digest| digest != current.action_digest)
        {
            return Err(StoreError::Invalid(
                "Approval confirmation does not match its exact action".to_owned(),
            ));
        }
        let mut next = current;
        next.status = command.decision.status().to_owned();
        next.resolved_by = Some(json!({
            "principal_id": command.actor.principal_id,
            "kind": command.actor.principal_kind,
        }));
        next.resolved_at = Some(command.event.recorded_at.clone());
        next.version = next
            .version
            .checked_add(1)
            .ok_or_else(|| StoreError::Integrity("Approval version overflow".to_owned()))?;

        let state_ref = put_approval_state(&self.store, &command.workspace_id, &next)?;
        self.run_trust(move |connection| resolve_transaction(connection, command, next, state_ref))
    }
}

include!("trust_parts/part01.rs");
include!("trust_parts/part02.rs");
include!("trust_parts/part03.rs");
