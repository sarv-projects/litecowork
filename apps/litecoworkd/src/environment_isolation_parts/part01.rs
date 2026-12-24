fn read_preparation_journal_entry(
    path: &Path,
) -> Result<PreparationJournalEntry, IsolationStoreError> {
    let file = open_existing_preparation_journal_file(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(IsolationStoreError::InvalidRecord(
            "preparation journal entry is not a regular file".into(),
        ));
    }
    validate_private_journal_file(&opened)?;
    if opened.len() > MAX_PREPARATION_JOURNAL_ENTRY_BYTES as u64 {
        return Err(IsolationStoreError::InvalidRecord(
            "preparation journal entry exceeds its size limit".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(MAX_PREPARATION_JOURNAL_ENTRY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_PREPARATION_JOURNAL_ENTRY_BYTES {
        return Err(IsolationStoreError::InvalidRecord(
            "preparation journal entry exceeds its size limit".into(),
        ));
    }
    let entry: PreparationJournalEntry = serde_json::from_slice(&bytes).map_err(|_| {
        IsolationStoreError::InvalidRecord("preparation journal entry is unreadable".into())
    })?;
    validate_preparation_entry(&entry)?;
    Ok(entry)
}

fn open_existing_preparation_journal_file(path: &Path) -> Result<File, IsolationStoreError> {
    #[cfg(unix)]
    {
        let descriptor = rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|error| {
            if error == rustix::io::Errno::LOOP {
                IsolationStoreError::InvalidRecord(
                    "preparation journal file is not a regular file".into(),
                )
            } else {
                IsolationStoreError::Io(std::io::Error::from(error))
            }
        })?;
        Ok(File::from(descriptor))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .custom_flags(WINDOWS_FILE_FLAG_OPEN_REPARSE_POINT);
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal file is not a regular file".into(),
            ));
        }
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(IsolationStoreError::InvalidRecord(
            "preparation journal file access is unsupported on this platform".into(),
        ))
    }
}

fn validate_private_journal_file(metadata: &fs::Metadata) -> Result<(), IsolationStoreError> {
    if !metadata.is_file() {
        return Err(IsolationStoreError::InvalidRecord(
            "preparation journal file is not regular".into(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal file permissions or owner are unsafe".into(),
            ));
        }
    }
    Ok(())
}

fn serialize_preparation_entry(
    entry: &PreparationJournalEntry,
) -> Result<Vec<u8>, IsolationStoreError> {
    let mut bytes = serde_json::to_vec(entry).map_err(|_| {
        IsolationStoreError::InvalidRecord("preparation journal serialization failed".into())
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn validate_preparation_intent(
    intent: &PreparationJournalIntent,
) -> Result<(), IsolationStoreError> {
    for value in [
        &intent.attempt_id,
        &intent.environment_id,
        &intent.workspace_id,
        &intent.task_id,
        &intent.step_id,
        &intent.runtime_id,
        &intent.runtime_incarnation_id,
    ] {
        validate_identifier(value)?;
    }
    if intent.provider_scope_id.len() != 32
        || !intent
            .provider_scope_id
            .bytes()
            .all(|value| value.is_ascii_hexdigit() && !value.is_ascii_uppercase())
    {
        return Err(IsolationStoreError::InvalidRecord(
            "provider scope identity is not a lowercase 128-bit token".into(),
        ));
    }
    if intent.admission_idempotency_key.is_empty()
        || intent.admission_idempotency_key.len() > 200
        || !intent.admission_idempotency_key.bytes().all(|value| {
            value.is_ascii_alphanumeric() || matches!(value, b'-' | b'_' | b'.' | b':')
        })
    {
        return Err(IsolationStoreError::InvalidRecord(
            "admission idempotency key is malformed".into(),
        ));
    }
    for digest in [
        &intent.request_digest,
        &intent.normalized_policy_digest,
        &intent.pinned_input_set_digest,
        &intent.readable_root_set_digest,
        &intent.writable_root_set_digest,
    ] {
        if !valid_sha256_digest(digest) {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal contains a malformed digest".into(),
            ));
        }
    }
    Ok(())
}

fn validate_held_scope(scope: &HeldProviderScopeIdentity) -> Result<(), IsolationStoreError> {
    if scope.leader_pid == 0
        || scope.leader_start_time_ticks == 0
        || !valid_sha256_digest(&scope.process_scope_digest)
    {
        return Err(IsolationStoreError::InvalidRecord(
            "held provider scope identity is incomplete".into(),
        ));
    }
    if !scope.unit_name.starts_with("litecowork-attempt-") || !scope.unit_name.ends_with(".scope") {
        return Err(IsolationStoreError::InvalidRecord(
            "held provider scope unit name is malformed".into(),
        ));
    }
    Ok(())
}

fn validate_receipt_matches(
    intent: &PreparationJournalIntent,
    receipt: &PreparationAdmissionReceipt,
) -> Result<(), IsolationStoreError> {
    if receipt.receipt_id.is_empty()
        || receipt.receipt_id.len() > 128
        || !receipt
            .receipt_id
            .bytes()
            .all(|value| value.is_ascii_alphanumeric() || matches!(value, b'-' | b'_' | b'.'))
        || receipt.idempotency_key != intent.admission_idempotency_key
        || receipt.request_digest != intent.request_digest
        || receipt.workspace_id != intent.workspace_id
        || receipt.task_id != intent.task_id
        || receipt.attempt_id != intent.attempt_id
        || receipt.environment_id != intent.environment_id
        || receipt.runtime_id != intent.runtime_id
        || receipt.runtime_incarnation_id != intent.runtime_incarnation_id
    {
        return Err(IsolationStoreError::JournalConflict);
    }
    Ok(())
}

fn validate_preparation_entry(entry: &PreparationJournalEntry) -> Result<(), IsolationStoreError> {
    if entry.schema_version != PREPARATION_JOURNAL_VERSION {
        return Err(IsolationStoreError::InvalidRecord(
            "unsupported preparation journal version".into(),
        ));
    }
    validate_preparation_intent(&entry.intent)?;
    match (entry.phase, &entry.held_scope, &entry.admission_receipt) {
        (PreparationJournalPhase::IntentWritten, None, None) => {}
        (PreparationJournalPhase::ScopeHeld, Some(scope), None) => {
            validate_held_scope(scope)?;
            if scope.unit_name != scope_unit_name(&entry.intent.provider_scope_id) {
                return Err(IsolationStoreError::JournalConflict);
            }
        }
        (
            PreparationJournalPhase::AdmissionCommitted
            | PreparationJournalPhase::LaunchHandoffAttempted,
            Some(scope),
            Some(receipt),
        ) => {
            validate_held_scope(scope)?;
            if scope.unit_name != scope_unit_name(&entry.intent.provider_scope_id) {
                return Err(IsolationStoreError::JournalConflict);
            }
            validate_receipt_matches(&entry.intent, receipt)?;
        }
        _ => {
            return Err(IsolationStoreError::InvalidRecord(
                "preparation journal phase has inconsistent evidence".into(),
            ));
        }
    }
    Ok(())
}

fn valid_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

fn scope_unit_name(provider_scope_id: &str) -> String {
    format!("litecowork-attempt-{provider_scope_id}.scope")
}

fn sync_private_directory(path: &Path) -> Result<(), IsolationStoreError> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}

fn validate_identifier(value: &str) -> Result<(), IsolationStoreError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        || value == "."
        || value == ".."
    {
        return Err(IsolationStoreError::InvalidIdentifier(value.to_owned()));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Probe the local provider on this host.
///
/// The probe is deliberately conservative. It reports what the host exposes, and it
/// never claims that an enforcement dimension is active: only an observed launch can
/// produce an attestation.
pub fn probe_local_provider() -> LocalProviderProbe {
    linux_process_scope::probe_local_provider()
}

/// Convert a provider probe into observed enforcement facts.
///
/// A probe cannot prove that a restriction was enforced at run time, so every
/// dimension is reported as `Unknown`. The resulting attestation is refused by
/// [`evaluate_isolation_admission`], which is the intended fail-closed behaviour.
pub fn facts_from_probe(capabilities: &LocalProviderProbe) -> ProviderIsolationFacts {
    ProviderIsolationFacts {
        provider_kind: "local-bubblewrap".to_owned(),
        provider_version: "1".to_owned(),
        operating_system: capabilities.operating_system.clone(),
        operating_system_build: capabilities.operating_system_build.clone(),
        filesystem_enforcement: EnforcementStatus::Unknown,
        process_tree_enforcement: EnforcementStatus::Unknown,
        network_enforcement: EnforcementStatus::Unknown,
        resource_limit_enforcement: EnforcementStatus::Unknown,
    }
}

/// Positive evidence collected from one held Bubblewrap/cgroup scope observation.
///
/// Each dimension is independently fail-closed: a missing observation maps to
/// [`EnforcementStatus::Unknown`], never to success inferred from configuration.
/// Network denial and full resource-limit readback are separate from the
/// filesystem tmpfs probe and process-identity recheck.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HeldScopeObservation {
    pub operating_system: String,
    pub operating_system_build: String,
    /// Trusted runner verified tmpfs type/capacity, writable aliases, and EROFS on
    /// root/staged inputs.
    pub filesystem_roots_enforced: bool,
    /// Live process/cgroup identity was captured and rechecked against the journal.
    pub process_tree_identity_rechecked: bool,
    /// Network namespace denial was positively observed (loopback/public refused).
    pub network_namespace_denied: bool,
    /// Cgroup memory/pids/cpu limits and the exact tmpfs capacity were read back and
    /// matched the requested policy. Output-quota helpers alone must not set this.
    pub resource_limits_matched: bool,
}

fn enforced_or_unknown(observed: bool) -> EnforcementStatus {
    if observed {
        EnforcementStatus::Enforced
    } else {
        EnforcementStatus::Unknown
    }
}

/// Map held-scope observation bits into provider facts without inventing enforcement.
pub fn facts_from_held_observation(observation: &HeldScopeObservation) -> ProviderIsolationFacts {
    ProviderIsolationFacts {
        provider_kind: "local-bubblewrap".to_owned(),
        provider_version: "1".to_owned(),
        operating_system: observation.operating_system.clone(),
        operating_system_build: observation.operating_system_build.clone(),
        filesystem_enforcement: enforced_or_unknown(observation.filesystem_roots_enforced),
        process_tree_enforcement: enforced_or_unknown(
            observation.process_tree_identity_rechecked,
        ),
        network_enforcement: enforced_or_unknown(observation.network_namespace_denied),
        resource_limit_enforcement: enforced_or_unknown(observation.resource_limits_matched),
    }
}

/// Build and persist a Runtime-local attestation from a held-scope observation.
///
/// Persistence succeeds even when one or more dimensions remain `Unknown`; admission
/// still fails closed until every required dimension is `ENFORCED`. Probe-only callers
/// must continue to use [`facts_from_probe`] rather than fabricating observation bits.
pub fn persist_attestation_from_held_observation(
    store: &RuntimeLocalIsolationStore,
    identity: &IsolationIdentity,
    prepared: &PreparedRootDigests,
    observation: &HeldScopeObservation,
    observed_at_ms: i64,
    ttl_ms: i64,
) -> Result<IsolationAttestation, IsolationStoreError> {
    let attestation = build_attestation(
        identity,
        prepared,
        facts_from_held_observation(observation),
        observed_at_ms,
        ttl_ms,
    )?;
    store.store(&attestation)?;
    Ok(attestation)
}

/// Digest of a normalized isolation policy.
///
/// The policy is expressed as an ordered list of normalized labels so that the
/// Runtime and the provider derive the same digest for the same logical policy.
pub fn normalized_policy_digest(labels: &[String]) -> String {
    let mut unique = std::collections::BTreeSet::new();
    for label in labels {
        unique.insert(label.trim().to_owned());
    }
    let mut hasher = Sha256::new();
    for label in unique {
        hasher.update(label.as_bytes());
        hasher.update(b"\n");
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Digest of a structured normalized policy.
pub fn normalized_policy_digest_from_json(value: &serde_json::Value) -> String {
    let mut hasher = Sha256::new();
    hash_canonical(value, &mut hasher);
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

fn hash_canonical(value: &serde_json::Value, hasher: &mut Sha256) {
    match value {
        serde_json::Value::Null => hasher.update(b"null"),
        serde_json::Value::Bool(true) => hasher.update(b"true"),
        serde_json::Value::Bool(false) => hasher.update(b"false"),
        serde_json::Value::Number(number) => {
            hasher.update(b"n");
            hasher.update(number.to_string().as_bytes());
        }
        serde_json::Value::String(text) => {
            hasher.update(b"s");
            hasher.update(text.as_bytes());
        }
        serde_json::Value::Array(items) => {
            hasher.update(b"[");
            for item in items {
                hash_canonical(item, hasher);
                hasher.update(b",");
            }
            hasher.update(b"]");
        }
        serde_json::Value::Object(entries) => {
            hasher.update(b"{");
            let mut keys = entries.keys().collect::<Vec<_>>();
            keys.sort();
            for key in keys {
                hasher.update(b"k");
                hasher.update(key.as_bytes());
                hasher.update(b"v");
                hash_canonical(&entries[key], hasher);
                hasher.update(b",");
            }
            hasher.update(b"}");
        }
    }
}

/// Map a normalized policy document into its stable label list.
pub fn policy_labels(value: &serde_json::Value) -> Vec<String> {
    let mut labels = Vec::new();
    if let serde_json::Value::Object(entries) = value {
        for (key, entry) in entries {
            labels.push(format!("{key}={}", canonical_label(entry)));
        }
    }
    labels.sort();
    labels
}

fn canonical_label(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(true) => "true".to_owned(),
        serde_json::Value::Bool(false) => "false".to_owned(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => {
            let inner = items.iter().map(canonical_label).collect::<Vec<_>>();
            format!("[{}]", inner.join(","))
        }
        serde_json::Value::Object(entries) => {
            let mut keys = entries.keys().collect::<Vec<_>>();
            keys.sort();
            let inner = keys
                .iter()
                .map(|key| format!("{key}={}", canonical_label(&entries[*key])))
                .collect::<Vec<_>>();
            format!("{{{}}}", inner.join(","))
        }
    }
}

/// The current wall-clock time in Unix epoch milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

/// Build the digest of a private execution identity.
///
/// The execution identity is Runtime-local and never published; only its digest is
/// used to bind a quiescence observation.
pub fn execution_identity_digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0x1f]);
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Sorted label map helper used by provider adapters that must record several
/// observations without depending on iteration order.
pub fn sorted_observations(observations: &[(&str, &str)]) -> BTreeMap<String, String> {
    observations
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

include!("../environment_isolation_tests.rs");
