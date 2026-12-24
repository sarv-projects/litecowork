//! Runtime-local isolation evidence for Task-scoped Environments.
//!
//! `docs/ENVIRONMENTS.md` requires that, before an AgentSession or Attempt can start,
//! the selected provider returns a Runtime-local, non-secret `IsolationAttestation`
//! bound to the Environment, Task, current Runtime incarnation, provider identity, OS
//! build, and normalized isolation policy digest. The Runtime then checks that every
//! required enforcement field is `ENFORCED`, that the attestation is current, and that
//! its policy/input digests match the admission request.
//!
//! Three rules shape this module:
//!
//! 1. The attestation is *operational evidence*, not a grant. It never authorizes a
//!    capability, never satisfies an ExecutionLease, and never appears in a domain
//!    event, aggregate snapshot, backup, Operator projection, Agent prompt, or Task
//!    packet. It lives only in the private incarnation-scoped store below.
//! 2. `NOT_ENFORCED` is an observed rejection and `UNKNOWN` preserves uncertainty.
//!    Neither is ever coerced into success.
//! 3. A provider capability *probe* is not enforcement evidence. The attestation is
//!    only produced from an observed launch; a probe alone yields `UNKNOWN` and the
//!    admission check therefore fails closed.

use linux_process_scope::LocalProviderProbe;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Maximum lifetime of an isolation attestation.
///
/// An attestation that outlives its observation window would silently certify a
/// provider state the Runtime has not re-checked.
pub const MAX_ATTESTATION_TTL_MS: i64 = 15 * 60 * 1000;

use domain_environment::environment::EnforcementStatus;

/// The digests a prepared Environment root contributes to an attestation.
///
/// A provider adapter fills this from the materialized staging result. The Runtime
/// only ever sees digests, never a host filesystem path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedRootDigests {
    pub pinned_input_set_digest: String,
    pub readable_root_set_digest: String,
    pub writable_root_set_digest: String,
}

/// Identity a provider observation is bound to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IsolationIdentity {
    pub environment_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    /// Digest of the normalized isolation policy that was requested.
    pub normalized_policy_digest: String,
}

/// Provider facts observed while an Environment was actually prepared.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderIsolationFacts {
    pub provider_kind: String,
    pub provider_version: String,
    pub operating_system: String,
    pub operating_system_build: String,
    pub filesystem_enforcement: EnforcementStatus,
    pub process_tree_enforcement: EnforcementStatus,
    pub network_enforcement: EnforcementStatus,
    pub resource_limit_enforcement: EnforcementStatus,
}

/// Runtime-local isolation evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationAttestation {
    pub environment_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub provider_kind: String,
    pub provider_version: String,
    pub operating_system: String,
    pub operating_system_build: String,
    pub normalized_policy_digest: String,
    pub pinned_input_set_digest: String,
    pub readable_root_set_digest: String,
    pub writable_root_set_digest: String,
    pub filesystem_enforcement: EnforcementStatus,
    pub process_tree_enforcement: EnforcementStatus,
    pub network_enforcement: EnforcementStatus,
    pub resource_limit_enforcement: EnforcementStatus,
    /// Unix epoch milliseconds when the provider observation was taken.
    pub observed_at_ms: i64,
    /// Unix epoch milliseconds after which the attestation is stale.
    pub expires_at_ms: i64,
}

/// Result of a provider quiescence observation.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QuiescenceResult {
    /// The provider positively observed that no writer remains.
    Quiescent,
    /// The provider could not establish that no writer remains.
    Unknown,
}

/// Runtime-local observation that a provider execution identity has stopped writing.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuiescenceObservation {
    pub environment_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub execution_identity_digest: String,
    pub process_scope_digest: String,
    pub result: QuiescenceResult,
    pub observed_at_ms: i64,
}

/// The admission request an attestation is checked against.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IsolationAdmissionRequest {
    pub environment_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub normalized_policy_digest: String,
    pub pinned_input_set_digest: String,
    pub readable_root_set_digest: String,
    pub writable_root_set_digest: String,
    pub now_ms: i64,
}

/// Why an isolation admission was refused.
///
/// Every variant is a fail-closed outcome. None of them may be reported to an Agent as
/// an internal store string.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IsolationAdmissionError {
    AttestationMissing,
    EnvironmentMismatch,
    WorkspaceMismatch,
    TaskMismatch,
    RuntimeMismatch,
    RuntimeIncarnationMismatch,
    PolicyDigestMismatch,
    PinnedInputSetMismatch,
    ReadableRootSetMismatch,
    WritableRootSetMismatch,
    FilesystemEnforcementMissing,
    ProcessTreeEnforcementMissing,
    NetworkEnforcementMissing,
    ResourceLimitEnforcementMissing,
    AttestationExpired,
    ObservationFromTheFuture,
}

impl IsolationAdmissionError {
    /// Stable, non-sensitive reason code suitable for a blocker projection.
    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::AttestationMissing => "ISOLATION_ATTESTATION_MISSING",
            Self::EnvironmentMismatch => "ISOLATION_ENVIRONMENT_MISMATCH",
            Self::WorkspaceMismatch => "ISOLATION_WORKSPACE_MISMATCH",
            Self::TaskMismatch => "ISOLATION_TASK_MISMATCH",
            Self::RuntimeMismatch => "ISOLATION_RUNTIME_MISMATCH",
            Self::RuntimeIncarnationMismatch => "ISOLATION_RUNTIME_INCARNATION_MISMATCH",
            Self::PolicyDigestMismatch => "ISOLATION_POLICY_DIGEST_MISMATCH",
            Self::PinnedInputSetMismatch => "ISOLATION_PINNED_INPUT_SET_MISMATCH",
            Self::ReadableRootSetMismatch => "ISOLATION_READABLE_ROOT_SET_MISMATCH",
            Self::WritableRootSetMismatch => "ISOLATION_WRITABLE_ROOT_SET_MISMATCH",
            Self::FilesystemEnforcementMissing => "ISOLATION_FILESYSTEM_NOT_ENFORCED",
            Self::ProcessTreeEnforcementMissing => "ISOLATION_PROCESS_TREE_NOT_ENFORCED",
            Self::NetworkEnforcementMissing => "ISOLATION_NETWORK_NOT_ENFORCED",
            Self::ResourceLimitEnforcementMissing => "ISOLATION_RESOURCE_LIMITS_NOT_ENFORCED",
            Self::AttestationExpired => "ISOLATION_ATTESTATION_EXPIRED",
            Self::ObservationFromTheFuture => "ISOLATION_OBSERVATION_FROM_THE_FUTURE",
        }
    }
}

/// Why a quiescence observation was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuiescenceAdmissionError {
    ObservationMissing,
    EnvironmentMismatch,
    RuntimeMismatch,
    RuntimeIncarnationMismatch,
    ExecutionIdentityMismatch,
    ProcessScopeMismatch,
    ResultNotQuiescent,
    ObservationFromTheFuture,
}

impl QuiescenceAdmissionError {
    pub fn reason_code(&self) -> &'static str {
        match self {
            Self::ObservationMissing => "QUIESCENCE_OBSERVATION_MISSING",
            Self::EnvironmentMismatch => "QUIESCENCE_ENVIRONMENT_MISMATCH",
            Self::RuntimeMismatch => "QUIESCENCE_RUNTIME_MISMATCH",
            Self::RuntimeIncarnationMismatch => "QUIESCENCE_RUNTIME_INCARNATION_MISMATCH",
            Self::ExecutionIdentityMismatch => "QUIESCENCE_EXECUTION_IDENTITY_MISMATCH",
            Self::ProcessScopeMismatch => "QUIESCENCE_PROCESS_SCOPE_MISMATCH",
            Self::ResultNotQuiescent => "QUIESCENCE_NOT_CONFIRMED",
            Self::ObservationFromTheFuture => "QUIESCENCE_OBSERVATION_FROM_THE_FUTURE",
        }
    }
}

/// Errors raised while producing or storing isolation evidence.
#[derive(Debug)]
pub enum IsolationStoreError {
    InvalidIdentifier(String),
    Io(std::io::Error),
    InvalidRecord(String),
    AlreadyStored,
    StaleAttestation,
    IncarnationMismatch,
    JournalConflict,
    JournalTransition(&'static str),
}

impl From<std::io::Error> for IsolationStoreError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl std::fmt::Display for IsolationStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidIdentifier(detail) => {
                write!(f, "invalid isolation identifier: {detail}")
            }
            Self::Io(error) => write!(f, "isolation store I/O failed: {error}"),
            Self::InvalidRecord(detail) => write!(f, "invalid isolation record: {detail}"),
            Self::AlreadyStored => {
                write!(
                    f,
                    "an isolation attestation is already stored for this environment"
                )
            }
            Self::StaleAttestation => {
                write!(
                    f,
                    "the stored isolation attestation is newer than the candidate"
                )
            }
            Self::IncarnationMismatch => write!(
                f,
                "the isolation attestation belongs to a different runtime incarnation"
            ),
            Self::JournalConflict => {
                f.write_str("preparation journal identity conflicts with the existing record")
            }
            Self::JournalTransition(detail) => {
                write!(f, "invalid preparation journal transition: {detail}")
            }
        }
    }
}

impl std::error::Error for IsolationStoreError {}

/// Build the attestation for a prepared, observed Environment.
///
/// The digests come from the prepared staging result, so an attestation cannot claim a
/// root set or input set that was never materialized. `facts` must describe what the
/// provider actually observed; a caller that only probed the provider must pass
/// `EnforcementStatus::Unknown`, which fails admission.
pub fn build_attestation(
    identity: &IsolationIdentity,
    prepared: &PreparedRootDigests,
    facts: ProviderIsolationFacts,
    observed_at_ms: i64,
    ttl_ms: i64,
) -> Result<IsolationAttestation, IsolationStoreError> {
    if ttl_ms <= 0 || ttl_ms > MAX_ATTESTATION_TTL_MS {
        return Err(IsolationStoreError::InvalidRecord(
            "isolation attestation ttl is out of range".into(),
        ));
    }
    Ok(IsolationAttestation {
        environment_id: identity.environment_id.clone(),
        workspace_id: identity.workspace_id.clone(),
        task_id: identity.task_id.clone(),
        runtime_id: identity.runtime_id.clone(),
        runtime_incarnation_id: identity.runtime_incarnation_id.clone(),
        provider_kind: facts.provider_kind,
        provider_version: facts.provider_version,
        operating_system: facts.operating_system,
        operating_system_build: facts.operating_system_build,
        normalized_policy_digest: identity.normalized_policy_digest.clone(),
        pinned_input_set_digest: prepared.pinned_input_set_digest.clone(),
        readable_root_set_digest: prepared.readable_root_set_digest.clone(),
        writable_root_set_digest: prepared.writable_root_set_digest.clone(),
        filesystem_enforcement: facts.filesystem_enforcement,
        process_tree_enforcement: facts.process_tree_enforcement,
        network_enforcement: facts.network_enforcement,
        resource_limit_enforcement: facts.resource_limit_enforcement,
        observed_at_ms,
        expires_at_ms: observed_at_ms.saturating_add(ttl_ms),
    })
}

/// Check an attestation against the current admission request.
///
/// The check fails closed. Every required enforcement dimension must be positively
/// `ENFORCED`; `NOT_ENFORCED` and `UNKNOWN` are both refused.
pub fn evaluate_isolation_admission(
    attestation: Option<&IsolationAttestation>,
    request: &IsolationAdmissionRequest,
) -> Result<(), IsolationAdmissionError> {
    let attestation = attestation.ok_or(IsolationAdmissionError::AttestationMissing)?;
    if attestation.environment_id != request.environment_id {
        return Err(IsolationAdmissionError::EnvironmentMismatch);
    }
    if attestation.workspace_id != request.workspace_id {
        return Err(IsolationAdmissionError::WorkspaceMismatch);
    }
    if attestation.task_id != request.task_id {
        return Err(IsolationAdmissionError::TaskMismatch);
    }
    if attestation.runtime_id != request.runtime_id {
        return Err(IsolationAdmissionError::RuntimeMismatch);
    }
    if attestation.runtime_incarnation_id != request.runtime_incarnation_id {
        return Err(IsolationAdmissionError::RuntimeIncarnationMismatch);
    }
    if attestation.normalized_policy_digest != request.normalized_policy_digest {
        return Err(IsolationAdmissionError::PolicyDigestMismatch);
    }
    if attestation.pinned_input_set_digest != request.pinned_input_set_digest {
        return Err(IsolationAdmissionError::PinnedInputSetMismatch);
    }
    if attestation.readable_root_set_digest != request.readable_root_set_digest {
        return Err(IsolationAdmissionError::ReadableRootSetMismatch);
    }
    if attestation.writable_root_set_digest != request.writable_root_set_digest {
        return Err(IsolationAdmissionError::WritableRootSetMismatch);
    }
    if !attestation.filesystem_enforcement.is_enforced() {
        return Err(IsolationAdmissionError::FilesystemEnforcementMissing);
    }
    if !attestation.process_tree_enforcement.is_enforced() {
        return Err(IsolationAdmissionError::ProcessTreeEnforcementMissing);
    }
    if !attestation.network_enforcement.is_enforced() {
        return Err(IsolationAdmissionError::NetworkEnforcementMissing);
    }
    if !attestation.resource_limit_enforcement.is_enforced() {
        return Err(IsolationAdmissionError::ResourceLimitEnforcementMissing);
    }
    if request.now_ms < attestation.observed_at_ms {
        return Err(IsolationAdmissionError::ObservationFromTheFuture);
    }
    if request.now_ms >= attestation.expires_at_ms {
        return Err(IsolationAdmissionError::AttestationExpired);
    }
    Ok(())
}

/// Check a quiescence observation against the writer that is about to be released.
///
/// Only a positive `QUIESCENT` observation for the current Environment, Runtime
/// incarnation, and exact private execution identity releases a writer fence.
pub fn evaluate_quiescence(
    observation: Option<&QuiescenceObservation>,
    environment_id: &str,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    execution_identity_digest: &str,
    process_scope_digest: &str,
    now_ms: i64,
) -> Result<(), QuiescenceAdmissionError> {
    let observation = observation.ok_or(QuiescenceAdmissionError::ObservationMissing)?;
    if observation.environment_id != environment_id {
        return Err(QuiescenceAdmissionError::EnvironmentMismatch);
    }
    if observation.runtime_id != runtime_id {
        return Err(QuiescenceAdmissionError::RuntimeMismatch);
    }
    if observation.runtime_incarnation_id != runtime_incarnation_id {
        return Err(QuiescenceAdmissionError::RuntimeIncarnationMismatch);
    }
    if observation.execution_identity_digest != execution_identity_digest {
        return Err(QuiescenceAdmissionError::ExecutionIdentityMismatch);
    }
    if observation.process_scope_digest != process_scope_digest {
        return Err(QuiescenceAdmissionError::ProcessScopeMismatch);
    }
    if observation.result != QuiescenceResult::Quiescent {
        return Err(QuiescenceAdmissionError::ResultNotQuiescent);
    }
    if now_ms < observation.observed_at_ms {
        return Err(QuiescenceAdmissionError::ObservationFromTheFuture);
    }
    Ok(())
}

/// Private, incarnation-scoped store for Runtime-local isolation evidence.
///
/// The store is deliberately *not* a domain store. Nothing here is an event source,
/// an aggregate snapshot, a backup, or an Operator projection, and the directory is
/// created with owner-only permissions. A Runtime restart creates a new incarnation
/// directory, so an attestation from a previous incarnation is never visible to the
/// new one.
#[derive(Clone, Debug)]
pub struct RuntimeLocalIsolationStore {
    directory: PathBuf,
    runtime_id: String,
    runtime_incarnation_id: String,
}

const PREPARATION_JOURNAL_VERSION: u8 = 1;
const PREPARATION_JOURNAL_LOCK_FILE: &str = ".journal.lock";
const MAX_PREPARATION_JOURNAL_ENTRY_BYTES: usize = 16 * 1024;
#[cfg(windows)]
const WINDOWS_FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Exact non-secret identity committed to the Runtime-private write-ahead journal before
/// a provider may create any external scope or filesystem state. The idempotency key is a
/// server-generated request identity, not an authorization credential.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationJournalIntent {
    pub attempt_id: String,
    pub environment_id: String,
    pub workspace_id: String,
    pub task_id: String,
    pub step_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    /// Deterministic provider scope token, known before the external scope is created.
    pub provider_scope_id: String,
    pub admission_idempotency_key: String,
    pub request_digest: String,
    pub normalized_policy_digest: String,
    pub pinned_input_set_digest: String,
    pub readable_root_set_digest: String,
    pub writable_root_set_digest: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HeldProviderScopeIdentity {
    pub unit_name: String,
    pub leader_pid: u32,
    pub leader_start_time_ticks: u64,
    pub process_scope_digest: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationAdmissionReceipt {
    pub receipt_id: String,
    pub idempotency_key: String,
    pub request_digest: String,
    pub workspace_id: String,
    pub task_id: String,
    pub attempt_id: String,
    pub environment_id: String,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PreparationJournalPhase {
    IntentWritten,
    ScopeHeld,
    AdmissionCommitted,
    LaunchHandoffAttempted,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparationJournalEntry {
    pub schema_version: u8,
    pub intent: PreparationJournalIntent,
    pub phase: PreparationJournalPhase,
    pub held_scope: Option<HeldProviderScopeIdentity>,
    pub admission_receipt: Option<PreparationAdmissionReceipt>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreparationReceiptLookup {
    /// The storage owner could not establish whether the admission transaction committed.
    Unknown,
    /// The storage owner read by the exact journaled idempotency key and found no receipt.
    DefinitelyAbsent,
    /// The storage owner read by the exact key and returned this committed receipt.
    ExactCommit(PreparationAdmissionReceipt),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreparationRecoveryAction {
    BlockUnknown,
    InspectExactProviderScope {
        provider_scope_id: String,
        held_scope: Option<HeldProviderScopeIdentity>,
    },
    RecoverCommittedAttempt {
        receipt: PreparationAdmissionReceipt,
        provider_scope_id: String,
        held_scope: HeldProviderScopeIdentity,
        launch_may_have_been_sent: bool,
    },
}

/// Durable Runtime-private recovery journal. Its directory is stable across Runtime
/// incarnations so startup can reconcile the previous incarnation's exact provider scope
/// and admission receipt. Entries contain no host paths, credentials or public authority.
#[derive(Clone, Debug)]
pub struct RuntimeLocalPreparationJournal {
    directory: PathBuf,
    runtime_id: String,
}

struct PreparationJournalFileLock {
    file: File,
}

impl Drop for PreparationJournalFileLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

impl RuntimeLocalIsolationStore {
    /// Open (or create) the private store for one Runtime incarnation.
    pub fn open(
        root: &Path,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Self, IsolationStoreError> {
        validate_identifier(runtime_id)?;
        validate_identifier(runtime_incarnation_id)?;
        let directory = root
            .join("isolation")
            .join(runtime_id)
            .join(runtime_incarnation_id);
        fs::create_dir_all(&directory)?;
        let metadata = fs::symlink_metadata(&directory)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(IsolationStoreError::InvalidRecord(
                "isolation store directory is not a real directory".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if metadata.uid() != rustix::process::geteuid().as_raw() {
                return Err(IsolationStoreError::InvalidRecord(
                    "isolation store directory owner mismatch".into(),
                ));
            }
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(windows)]
        windows_local_security::secure_current_user_directory(&directory)?;
        Ok(Self {
            directory,
            runtime_id: runtime_id.to_owned(),
            runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        })
    }

    pub fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    pub fn runtime_incarnation_id(&self) -> &str {
        &self.runtime_incarnation_id
    }

    fn record_path(&self, environment_id: &str) -> Result<PathBuf, IsolationStoreError> {
        validate_identifier(environment_id)?;
        Ok(self
            .directory
            .join(format!("{}.json", sha256_hex(environment_id.as_bytes()))))
    }

    /// Persist an attestation for one Environment.
    ///
    /// The write is a compare-and-swap: an existing attestation may only be replaced
    /// by a strictly newer observation, and only for the same Environment.
    pub fn store(&self, attestation: &IsolationAttestation) -> Result<(), IsolationStoreError> {
        if attestation.runtime_id != self.runtime_id {
            return Err(IsolationStoreError::IncarnationMismatch);
        }
        if attestation.runtime_incarnation_id != self.runtime_incarnation_id {
            return Err(IsolationStoreError::IncarnationMismatch);
        }
        let path = self.record_path(&attestation.environment_id)?;
        if let Some(existing) = self.load(&attestation.environment_id)? {
            if existing.observed_at_ms > attestation.observed_at_ms {
                return Err(IsolationStoreError::StaleAttestation);
            }
            if existing.observed_at_ms == attestation.observed_at_ms && existing != *attestation {
                return Err(IsolationStoreError::AlreadyStored);
            }
        }
        let mut bytes = serde_json::to_vec(attestation).map_err(|_| {
            IsolationStoreError::InvalidRecord("attestation serialization failed".into())
        })?;
        bytes.push(b'\n');
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(&path)
            .map_err(|error| IsolationStoreError::Io(error.error))?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    /// Load the attestation stored for one Environment.
    pub fn load(
        &self,
        environment_id: &str,
    ) -> Result<Option<IsolationAttestation>, IsolationStoreError> {
        let path = self.record_path(environment_id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(IsolationStoreError::Io(error)),
        };
        let attestation: IsolationAttestation = serde_json::from_slice(&bytes).map_err(|_| {
            IsolationStoreError::InvalidRecord("attestation record is unreadable".into())
        })?;
        if attestation.environment_id != environment_id {
            return Err(IsolationStoreError::InvalidRecord(
                "attestation record does not match its environment".into(),
            ));
        }
        if attestation.runtime_incarnation_id != self.runtime_incarnation_id {
            return Err(IsolationStoreError::IncarnationMismatch);
        }
        Ok(Some(attestation))
    }

    /// Drop the stored attestation for one Environment.
    ///
    /// Callers use this after a positive quiescence observation, when the Environment
    /// is destroyed, or when the provider binding is revoked.
    pub fn remove(&self, environment_id: &str) -> Result<bool, IsolationStoreError> {
        let path = self.record_path(environment_id)?;
        match fs::remove_file(&path) {
            Ok(()) => {
                #[cfg(unix)]
                File::open(&self.directory)?.sync_all()?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(IsolationStoreError::Io(error)),
        }
    }

    /// Return the newest unexpired attestation for one Workspace Task in this incarnation.
    ///
    /// Ambiguous ties (same `observed_at_ms`, different Environment) fail closed. Missing
    /// or expired rows return `Ok(None)` so Attempt admission can remain unavailable.
    pub fn find_current_for_task(
        &self,
        workspace_id: &str,
        task_id: &str,
        now_ms: i64,
    ) -> Result<Option<IsolationAttestation>, IsolationStoreError> {
        validate_identifier(workspace_id)?;
        validate_identifier(task_id)?;
        let mut best: Option<IsolationAttestation> = None;
        for item in fs::read_dir(&self.directory)? {
            let item = item?;
            let path = item.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let bytes = fs::read(&path)?;
            let attestation: IsolationAttestation =
                serde_json::from_slice(&bytes).map_err(|_| {
                    IsolationStoreError::InvalidRecord(
                        "attestation record is unreadable".into(),
                    )
                })?;
            let expected = self.record_path(&attestation.environment_id)?;
            if path.file_name() != expected.file_name() {
                return Err(IsolationStoreError::InvalidRecord(
                    "attestation filename does not match its Environment".into(),
                ));
            }
            if attestation.runtime_id != self.runtime_id
                || attestation.runtime_incarnation_id != self.runtime_incarnation_id
            {
                return Err(IsolationStoreError::IncarnationMismatch);
            }
            if attestation.workspace_id != workspace_id || attestation.task_id != task_id {
                continue;
            }
            if attestation.expires_at_ms <= now_ms {
                continue;
            }
            match &best {
                None => best = Some(attestation),
                Some(current) if attestation.observed_at_ms > current.observed_at_ms => {
                    best = Some(attestation);
                }
                Some(current)
                    if attestation.observed_at_ms == current.observed_at_ms
                        && attestation.environment_id != current.environment_id =>
                {
                    return Err(IsolationStoreError::InvalidRecord(
                        "ambiguous current IsolationAttestation for Task".into(),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(best)
    }
}

impl RuntimeLocalPreparationJournal {
    pub fn open(root: &Path, runtime_id: &str) -> Result<Self, IsolationStoreError> {
        validate_identifier(runtime_id)?;
        let directory = root.join("isolation").join(runtime_id).join("preparations");
        fs::create_dir_all(&directory)?;
        let metadata = fs::symlink_metadata(&directory)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal directory is not a real directory".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if metadata.uid() != rustix::process::geteuid().as_raw() {
                return Err(IsolationStoreError::InvalidRecord(
                    "preparation journal directory owner mismatch".into(),
                ));
            }
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(windows)]
        windows_local_security::secure_current_user_directory(&directory)?;
        Ok(Self {
            directory,
            runtime_id: runtime_id.to_owned(),
        })
    }

    fn record_path(&self, attempt_id: &str) -> Result<PathBuf, IsolationStoreError> {
        validate_identifier(attempt_id)?;
        Ok(self
            .directory
            .join(format!("{}.json", sha256_hex(attempt_id.as_bytes()))))
    }

    /// Persist the intent before creating a provider scope. Repeating the exact same
    /// begin request is idempotent; reusing an Attempt ID for different input conflicts.
    pub fn begin(
        &self,
        intent: PreparationJournalIntent,
    ) -> Result<PreparationJournalEntry, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        validate_preparation_intent(&intent)?;
        if intent.runtime_id != self.runtime_id {
            return Err(IsolationStoreError::IncarnationMismatch);
        }
        let entry = PreparationJournalEntry {
            schema_version: PREPARATION_JOURNAL_VERSION,
            intent,
            phase: PreparationJournalPhase::IntentWritten,
            held_scope: None,
            admission_receipt: None,
        };
        let path = self.record_path(&entry.intent.attempt_id)?;
        if let Some(existing) = self.load_unlocked(&entry.intent.attempt_id)? {
            return if existing == entry {
                Ok(existing)
            } else {
                Err(IsolationStoreError::JournalConflict)
            };
        }
        let bytes = serialize_preparation_entry(&entry)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        sync_private_directory(&self.directory)?;
        Ok(entry)
    }

    pub fn load(
        &self,
        attempt_id: &str,
    ) -> Result<Option<PreparationJournalEntry>, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        self.load_unlocked(attempt_id)
    }

    fn load_unlocked(
        &self,
        attempt_id: &str,
    ) -> Result<Option<PreparationJournalEntry>, IsolationStoreError> {
        let path = self.record_path(attempt_id)?;
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(IsolationStoreError::Io(error)),
            Ok(_) => {}
        }
        let entry = read_preparation_journal_entry(&path)?;
        if entry.intent.attempt_id != attempt_id || entry.intent.runtime_id != self.runtime_id {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal identity does not match its key".into(),
            ));
        }
        let expected = self.record_path(&entry.intent.attempt_id)?;
        if path.file_name() != expected.file_name() {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal filename does not match its key".into(),
            ));
        }
        Ok(Some(entry))
    }

    /// Enumerate durable intents left by any Runtime incarnation. Corrupt entries fail
    /// the whole scan so startup cannot silently overlook an unknown external scope.
    pub fn list_pending(&self) -> Result<Vec<PreparationJournalEntry>, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.directory)? {
            let item = item?;
            let path = item.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }
            let entry = read_preparation_journal_entry(&path)?;
            let expected = self.record_path(&entry.intent.attempt_id)?;
            if path.file_name() != expected.file_name() {
                return Err(IsolationStoreError::InvalidRecord(
                    "preparation journal filename does not match its key".into(),
                ));
            }
            if entry.intent.runtime_id != self.runtime_id {
                return Err(IsolationStoreError::IncarnationMismatch);
            }
            entries.push(entry);
        }
        entries.sort_by(|left, right| left.intent.attempt_id.cmp(&right.intent.attempt_id));
        Ok(entries)
    }

    pub fn record_scope_held(
        &self,
        attempt_id: &str,
        held_scope: HeldProviderScopeIdentity,
    ) -> Result<PreparationJournalEntry, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        validate_held_scope(&held_scope)?;
        let mut entry = self.required_entry_unlocked(attempt_id)?;
        let expected_unit = scope_unit_name(&entry.intent.provider_scope_id);
        if held_scope.unit_name != expected_unit {
            return Err(IsolationStoreError::JournalConflict);
        }
        match entry.phase {
            PreparationJournalPhase::IntentWritten => {
                entry.phase = PreparationJournalPhase::ScopeHeld;
                entry.held_scope = Some(held_scope);
                self.persist_entry(&entry)?;
                Ok(entry)
            }
            PreparationJournalPhase::ScopeHeld
                if entry.held_scope.as_ref() == Some(&held_scope) =>
            {
                Ok(entry)
            }
            _ => Err(IsolationStoreError::JournalTransition(
                "provider scope may be recorded only once".into(),
            )),
        }
    }

    pub fn record_admission_receipt(
        &self,
        attempt_id: &str,
        receipt: PreparationAdmissionReceipt,
    ) -> Result<PreparationJournalEntry, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        let mut entry = self.required_entry_unlocked(attempt_id)?;
        validate_receipt_matches(&entry.intent, &receipt)?;
        match entry.phase {
            PreparationJournalPhase::ScopeHeld => {
                entry.phase = PreparationJournalPhase::AdmissionCommitted;
                entry.admission_receipt = Some(receipt);
                self.persist_entry(&entry)?;
                Ok(entry)
            }
            PreparationJournalPhase::AdmissionCommitted
            | PreparationJournalPhase::LaunchHandoffAttempted
                if entry.admission_receipt.as_ref() == Some(&receipt) =>
            {
                Ok(entry)
            }
            _ => Err(IsolationStoreError::JournalTransition(
                "admission receipt requires the exact held scope".into(),
            )),
        }
    }

    pub fn mark_launch_handoff_attempted(
        &self,
        attempt_id: &str,
    ) -> Result<PreparationJournalEntry, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        let mut entry = self.required_entry_unlocked(attempt_id)?;
        match entry.phase {
            PreparationJournalPhase::AdmissionCommitted => {
                entry.phase = PreparationJournalPhase::LaunchHandoffAttempted;
                self.persist_entry(&entry)?;
                Ok(entry)
            }
            _ => Err(IsolationStoreError::JournalTransition(
                "launch handoff requires a committed admission receipt and is one-shot".into(),
            )),
        }
    }

    pub fn recovery_action(
        &self,
        attempt_id: &str,
        receipt: PreparationReceiptLookup,
    ) -> Result<PreparationRecoveryAction, IsolationStoreError> {
        let _lock = self.acquire_exclusive_lock()?;
        let entry = self.required_entry_unlocked(attempt_id)?;
        match receipt {
            PreparationReceiptLookup::Unknown => Ok(PreparationRecoveryAction::BlockUnknown),
            PreparationReceiptLookup::DefinitelyAbsent => {
                if entry.admission_receipt.is_some() {
                    return Err(IsolationStoreError::JournalConflict);
                }
                Ok(PreparationRecoveryAction::InspectExactProviderScope {
                    provider_scope_id: entry.intent.provider_scope_id,
                    held_scope: entry.held_scope,
                })
            }
            PreparationReceiptLookup::ExactCommit(receipt) => {
                validate_receipt_matches(&entry.intent, &receipt)?;
                let held_scope = entry
                    .held_scope
                    .clone()
                    .ok_or(IsolationStoreError::JournalConflict)?;
                if let Some(existing) = &entry.admission_receipt {
                    if existing != &receipt {
                        return Err(IsolationStoreError::JournalConflict);
                    }
                } else {
                    if entry.phase != PreparationJournalPhase::ScopeHeld {
                        return Err(IsolationStoreError::JournalConflict);
                    }
                    let mut committed = entry.clone();
                    committed.admission_receipt = Some(receipt.clone());
                    committed.phase = PreparationJournalPhase::AdmissionCommitted;
                    self.persist_entry(&committed)?;
                }
                Ok(PreparationRecoveryAction::RecoverCommittedAttempt {
                    receipt,
                    provider_scope_id: entry.intent.provider_scope_id,
                    held_scope,
                    launch_may_have_been_sent: entry.phase
                        == PreparationJournalPhase::LaunchHandoffAttempted,
                })
            }
        }
    }

    fn required_entry_unlocked(
        &self,
        attempt_id: &str,
    ) -> Result<PreparationJournalEntry, IsolationStoreError> {
        self.load_unlocked(attempt_id)?.ok_or_else(|| {
            IsolationStoreError::InvalidRecord("preparation journal entry is missing".into())
        })
    }

    fn persist_entry(&self, entry: &PreparationJournalEntry) -> Result<(), IsolationStoreError> {
        validate_preparation_entry(entry)?;
        let path = self.record_path(&entry.intent.attempt_id)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&self.directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temporary
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(windows)]
        windows_local_security::secure_current_user_file(temporary.path())?;
        temporary.write_all(&serialize_preparation_entry(entry)?)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&path)
            .map_err(|error| IsolationStoreError::Io(error.error))?;
        sync_private_directory(&self.directory)?;
        Ok(())
    }

    fn acquire_exclusive_lock(&self) -> Result<PreparationJournalFileLock, IsolationStoreError> {
        let path = self.directory.join(PREPARATION_JOURNAL_LOCK_FILE);
        let file = open_or_create_preparation_journal_lock(&path, &self.directory)?;
        fs2::FileExt::lock_exclusive(&file)?;
        Ok(PreparationJournalFileLock { file })
    }
}

fn open_or_create_preparation_journal_lock(
    path: &Path,
    directory: &Path,
) -> Result<File, IsolationStoreError> {
    loop {
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(IsolationStoreError::InvalidRecord(
                        "preparation journal lock is not a regular file".into(),
                    ));
                }
                let file = open_existing_preparation_journal_file(path)?;
                let opened = file.metadata()?;
                if !opened.is_file() {
                    return Err(IsolationStoreError::InvalidRecord(
                        "preparation journal lock is not a regular file".into(),
                    ));
                }
                validate_private_journal_file(&opened)?;
                return Ok(file);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut options = OpenOptions::new();
                options.read(true).write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                match options.open(path) {
                    Ok(file) => {
                        #[cfg(windows)]
                        windows_local_security::secure_current_user_file(path)?;
                        file.sync_all()?;
                        sync_private_directory(directory)?;
                        validate_private_journal_file(&file.metadata()?)?;
                        return Ok(file);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(IsolationStoreError::Io(error)),
                }
            }
            Err(error) => return Err(IsolationStoreError::Io(error)),
        }
    }
}

include!("environment_isolation_parts/part01.rs");
