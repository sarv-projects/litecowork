#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRootRecord {
    pub workspace_root_id: String,
    pub workspace_id: String,
    pub resource_id: String,
    pub location_id: String,
    pub display_name: String,
    pub watch_policy: String,
    pub replication_policy: String,
    pub status: String,
    pub added_by: Value,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

/// Read projection for the WorkspaceRoot list. `location_availability` is the last
/// committed ResourceLocation availability observed by the same bounded list query; it
/// is not a live Runtime probe. Keeping it on the projection lets the Operator explain a
/// paused or unavailable root without exposing its private locator or identity binding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WorkspaceRootListRecord {
    #[serde(flatten)]
    pub root: WorkspaceRootRecord,
    pub location_availability: String,
}

/// All identities needed to materialize a user-selected local folder as one persistent
/// root. `private_binding` is stored only in the incarnation-scoped local binding table;
/// it is excluded from request digests, events, and the returned value.
pub struct WorkspaceRootCreateCommit {
    pub request: WorkspaceCreateRequest,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub private_binding: LocalResourceLocationBindingRecord,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
    pub root: WorkspaceRootRecord,
    pub resource_created_event: EventDraft,
    pub location_observed_event: EventDraft,
    pub root_created_event: EventDraft,
}

pub struct WorkspaceRootStatusCommit {
    pub request: WorkspaceCreateRequest,
    pub expected_version: u64,
    pub action: WorkspaceRootStatusAction,
    /// Required only for `Resume`, which is accepted only after this Runtime
    /// incarnation has an atomically revalidated local identity binding.
    pub runtime_id: Option<String>,
    pub runtime_incarnation_id: Option<String>,
    pub root: WorkspaceRootRecord,
    pub event: EventDraft,
}

/// One owner-authorized Resume that commits the freshly checked local identity and the
/// PAUSED -> ACTIVE transition together. The previous bindings are compare inputs only;
/// the new bindings are installed for this Runtime incarnation.
pub struct WorkspaceRootResumeCommit {
    pub request: WorkspaceCreateRequest,
    pub expected_version: u64,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub previous_locator_binding: LocalResourceLocationBindingRecord,
    pub previous_file_identity_binding: LocalFileIdentityBindingRecord,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub locator_binding: LocalResourceLocationBindingRecord,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
    pub root: WorkspaceRootRecord,
    pub root_event: EventDraft,
    pub location_event: EventDraft,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceRootStatusAction {
    Pause,
    Resume,
    Revoke,
}

impl WorkspaceRootStatusAction {
    pub fn target_status(self) -> &'static str {
        match self {
            Self::Pause => "PAUSED",
            Self::Resume => "ACTIVE",
            Self::Revoke => "REVOKED",
        }
    }

    pub fn operation(self) -> &'static str {
        match self {
            Self::Pause => "workspace.root.pause.v1",
            // v2 requires live filesystem identity proof and one atomic Resume commit.
            Self::Resume => "workspace.root.resume.v2",
            Self::Revoke => "workspace.root.revoke.v1",
        }
    }

    pub fn reason_code(self) -> &'static str {
        match self {
            Self::Pause => "USER_PAUSED",
            Self::Resume => "USER_RESUMED",
            Self::Revoke => "USER_REVOKED",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedWorkspaceRoot {
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub root: WorkspaceRootRecord,
    pub events: Vec<DomainEvent>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedWorkspaceRootStatus {
    pub root: WorkspaceRootRecord,
    /// Point-in-time ResourceLocation availability returned with the status receipt.
    /// `None` supports receipts written before this projection field existed.
    #[serde(default)]
    pub location_availability: Option<String>,
    pub event: DomainEvent,
}

/// Safe explanation for a root whose prior local identity cannot be trusted. This enum
/// contains no locator or operating-system identity material.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum WorkspaceRootRevalidationFailure {
    NoPriorBinding,
    LocatorBindingMissing,
    FileIdentityBindingMissing,
    BindingMismatch,
    UnsupportedPlatform,
    InvalidLocator,
    IdentityChanged,
    IdentityUnavailable,
}

/// Runtime-local inputs returned for one non-revoked root. Private bindings are
/// intentionally carried in a non-Debug, non-Serde envelope and are trusted only after
/// the caller reopens the locator and verifies both identity projections.
pub enum WorkspaceRootRevalidationBindings {
    Previous {
        locator: LocalResourceLocationBindingRecord,
        file_identity: LocalFileIdentityBindingRecord,
    },
    Unavailable(WorkspaceRootRevalidationFailure),
    CurrentIncarnation {
        locator: LocalResourceLocationBindingRecord,
        file_identity: LocalFileIdentityBindingRecord,
    },
}

pub struct WorkspaceRootRevalidationCandidate {
    pub root: WorkspaceRootRecord,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub bindings: WorkspaceRootRevalidationBindings,
}

/// Safe result of one bounded, owner-requested local metadata census. This projection
/// intentionally contains counts and lifecycle only: no path, name, file identity,
/// content, Resource membership, or deletion claim is represented here.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRootScanResult {
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub request_id: String,
    pub root_version: u64,
    pub status: WorkspaceRootScanStatus,
    pub entries_examined: u32,
    pub files_observed: u32,
    pub partial_reason: Option<String>,
    pub completed_at: String,
}

/// Maximum number of in-root entries examined by one durable WorkspaceRoot scan.
/// Counts include directories and safely inspected non-regular entries; excluded names
/// consume the traversal budget but do not contribute to the returned count.
/// Keep domain and storage validation aligned with the Linux traversal budget.
pub const MAX_WORKSPACE_ROOT_SCAN_ENTRIES: u32 = 1_000;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkspaceRootScanStatus {
    Complete,
    Partial,
}

/// Exact private authorization context for one root scan. This type is never serialized
/// by the Operator and remains behind the authenticated Runtime boundary.
pub struct WorkspaceRootScanCandidate {
    pub root: WorkspaceRootRecord,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub bindings: WorkspaceRootRevalidationBindings,
}

/// Fenced, idempotent receipt commit after filesystem traversal has completed.
/// Membership candidates are Runtime-private inputs to the same receipt transaction;
/// their locator and raw OS identity fields must never cross the Operator/API boundary.
pub struct WorkspaceRootScanCommit {
    pub request: WorkspaceCreateRequest,
    pub workspace_id: String,
    pub workspace_root_id: String,
    pub expected_root_version: u64,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub result: WorkspaceRootScanResult,
    /// Derived file observations are committed atomically with this scan receipt.
    pub observations: Vec<WorkspaceRootFileObservation>,
    /// Canonical FILE Resource/Location proposals paired with observations. SQLite
    /// revalidates identity and current-incarnation bindings before persisting them.
    pub memberships: Vec<WorkspaceRootFileMembershipCandidate>,
}

/// Runtime-private candidate for atomically linking one root observation to its
/// canonical FILE Resource and path-specific ResourceLocation.
///
/// This type intentionally has no Serde or Debug implementation: it contains the
/// relative locator and raw filesystem identity tuple used only by the local store.
pub struct WorkspaceRootFileMembershipCandidate {
    pub observation: WorkspaceRootFileObservation,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub locator_binding: LocalResourceLocationBindingRecord,
    pub file_identity_binding: LocalFileIdentityBindingRecord,
}

/// One atomic startup decision for a root. The caller includes fresh private bindings
/// only after exact no-follow identity verification; failure commits contain none.
pub struct WorkspaceRootRevalidationCommit {
    pub request: WorkspaceCreateRequest,
    pub runtime_id: String,
    pub runtime_incarnation_id: String,
    pub expected_root_version: u64,
    pub root: WorkspaceRootRecord,
    pub resource: ResourceRecord,
    pub location: ResourceLocationRecord,
    pub locator_binding: Option<LocalResourceLocationBindingRecord>,
    pub file_identity_binding: Option<LocalFileIdentityBindingRecord>,
    pub root_event: Option<EventDraft>,
    pub location_event: Option<EventDraft>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedWorkspaceRootRevalidation {
    pub root: WorkspaceRootRecord,
    pub location: ResourceLocationRecord,
    pub events: Vec<DomainEvent>,
}

/// Atomic first registration of a local folder Resource, its current-incarnation
/// locator, and the WorkspaceRoot grant that authorizes future observation beneath it.
pub trait WorkspaceRootStore: Send + Sync {
    fn create_workspace_root(
        &self,
        commit: WorkspaceRootCreateCommit,
    ) -> Result<CommittedWorkspaceRoot, StoreError>;

    fn list_workspace_roots(
        &self,
        workspace_id: &str,
        status: Option<&str>,
        after_created_at: Option<&str>,
        after_workspace_root_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkspaceRootListRecord>, StoreError>;

    fn get_workspace_root(
        &self,
        workspace_id: &str,
        workspace_root_id: &str,
    ) -> Result<Option<WorkspaceRootRecord>, StoreError>;

    fn update_workspace_root_status(
        &self,
        commit: WorkspaceRootStatusCommit,
    ) -> Result<CommittedWorkspaceRootStatus, StoreError>;

    /// Atomically commits a freshly revalidated Resume, both current-incarnation local
    /// bindings, ResourceLocation availability, events, aggregate state, and the owner
    /// idempotency receipt.
    fn resume_workspace_root(
        &self,
        commit: WorkspaceRootResumeCommit,
    ) -> Result<CommittedWorkspaceRootStatus, StoreError>;

    /// Replays a prior owner status action only when the same principal, request ID,
    /// and canonical request payload match its committed receipt.
    fn get_workspace_root_status_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<CommittedWorkspaceRootStatus>, StoreError>;

    /// Enumerates non-revoked roots on this Runtime in stable bounded order. Private
    /// locator and raw identity values remain inside the non-serializable candidate.
    fn list_workspace_root_revalidation_candidates(
        &self,
        runtime_id: &str,
        runtime_incarnation_id: &str,
        after_created_at: Option<&str>,
        after_workspace_root_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkspaceRootRevalidationCandidate>, StoreError>;

    /// Atomically installs current-incarnation bindings after caller verification, or
    /// marks the root and location unavailable after a failed verification.
    fn commit_workspace_root_revalidation(
        &self,
        commit: WorkspaceRootRevalidationCommit,
    ) -> Result<CommittedWorkspaceRootRevalidation, StoreError>;

    /// Returns the exact private root authorization inputs only when the Workspace,
    /// root, ResourceLocation, Runtime incarnation, runtime binding, and local identity
    /// bindings are current and usable for a scan.
    fn get_workspace_root_scan_candidate(
        &self,
        principal_id: &str,
        workspace_id: &str,
        workspace_root_id: &str,
        runtime_id: &str,
        runtime_incarnation_id: &str,
    ) -> Result<Option<WorkspaceRootScanCandidate>, StoreError>;

    /// Replays an exact committed scan response for a principal/request pair.
    fn get_workspace_root_scan_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<WorkspaceRootScanResult>, StoreError>;

    /// Commits the summary receipt only if the root/Workspace/Runtime authorization
    /// still matches the scanned snapshot. No Resource or domain event is written.
    fn commit_workspace_root_scan(
        &self,
        commit: WorkspaceRootScanCommit,
    ) -> Result<WorkspaceRootScanResult, StoreError>;
}

/// Provenance for a file included through the browser's one-time folder picker.
/// This relative display path does not identify or authorize a filesystem location.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FolderImportMetadata {
    pub relative_path: String,
}

impl FolderImportMetadata {
    /// Validates the one-time folder-attachment path carried as provenance.
    ///
    /// This value is display/provenance metadata only. It must never be opened,
    /// joined to a filesystem path, or interpreted as a WorkspaceRoot grant.
    pub fn validate_for_display_name(&self, display_name: &str) -> Result<(), StoreError> {
        let value = self.relative_path.as_str();
        let segments: Vec<&str> = value.split('/').collect();
        let drive_qualified = segments.first().is_some_and(|segment| {
            let bytes = segment.as_bytes();
            bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        });
        let valid = !value.is_empty()
            && value.chars().count() <= 240
            && !value.starts_with('/')
            && !value.ends_with('/')
            && !value.contains('\\')
            && !value.chars().any(char::is_control)
            && !drive_qualified
            && (1..=128).contains(&segments.len())
            && segments.iter().all(|segment| {
                !segment.is_empty() && *segment != "." && *segment != ".." && segment.len() <= 255
            })
            && value == display_name;
        if !valid {
            return Err(StoreError::Invalid(
                "folder import path must be a normalized relative path matching the Resource display name".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Canonical digest syntax used for upload identity and content verification.
pub fn is_sha256_digest(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRevisionRecord {
    pub resource_revision_id: String,
    pub resource_id: String,
    pub parent_revision_ids: Vec<String>,
    pub provider_revision: Option<String>,
    pub content_digest: Option<String>,
    pub size_bytes: Option<u64>,
    pub media_type: Option<String>,
    pub observed_at: String,
    pub created_by: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CommittedResource {
    pub resource: ResourceRecord,
    pub revision: ResourceRevisionRecord,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ResourceSummary {
    pub resource_id: String,
    pub workspace_id: String,
    pub resource_revision_id: String,
    pub display_name: String,
    pub media_type: String,
    pub content_digest: String,
    pub size_bytes: u64,
    pub created_at: String,
}

/// A Resource revision selected as an immutable input. The closed serde shape matches
/// the Operator `PinnedResourceRef` schema so storage and preparation boundaries reject
/// caller-supplied paths or other authority-bearing extensions.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedResourceRef {
    pub workspace_id: String,
    pub resource_id: String,
    pub revision_id: String,
}

/// Search result for an imported, managed Resource. Search metadata is derived from
/// the current Resource revision and its local encrypted-blob location; it contains no
/// extracted text or provider locator.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceSearchRecord {
    pub summary: ResourceSummary,
    pub kind: String,
    pub location_id: String,
    pub availability: String,
    pub writable: bool,
    pub observed_revision_id: Option<String>,
    pub observed_digest: Option<String>,
    pub observed_at: String,
    pub last_checked_at: Option<String>,
    pub freshness: String,
    pub match_reasons: Vec<String>,
}

/// Rebuildable, revision-pinned encrypted text snapshot prepared before the SQLite
/// writer transaction. `term_tokens` contains only workspace-keyed MACs, never words.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedResourceTextIndex {
    pub workspace_id: String,
    pub resource_id: String,
    pub resource_revision_id: String,
    pub source_content_digest: String,
    pub extracted_text: BlobRef,
    pub parser_id: String,
    pub token_key_version: u32,
    pub term_tokens: Vec<String>,
    pub indexed_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResourceTextIndexSkipReason {
    UnsupportedType,
    OverSizeLimit,
    InvalidUtf8,
    ControlCharacters,
    TermLimitExceeded,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResourceTextIndexRebuildOutcome {
    Indexed,
    NotIndexable,
}

/// Owner-triggered rebuild of the current managed Resource's derived lexical index.
/// The immutable source identity is explicit so a stale Library row cannot rebuild a
/// newer Resource head by accident. `request_id` is durably replayed with the outcome.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ResourceTextIndexRebuildRequest {
    pub principal_id: String,
    pub request_id: String,
    pub workspace_id: String,
    pub resource_id: String,
    pub resource_revision_id: String,
    pub content_digest: String,
    pub indexed_at: String,
    pub correlation_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ResourceTextIndexRebuildResult {
    pub request_id: String,
    pub correlation_id: String,
    pub workspace_id: String,
    pub resource_id: String,
    pub resource_revision_id: String,
    pub content_digest: String,
    pub outcome: ResourceTextIndexRebuildOutcome,
    pub reason: Option<ResourceTextIndexSkipReason>,
}

/// A deterministic lexical match with a snippet recovered from its encrypted,
/// digest-verified revision snapshot. The ResourceRef must pin `resource_revision_id`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceTextSearchRecord {
    pub result: ResourceSearchRecord,
    pub resource_revision_id: String,
    pub source_content_digest: String,
    pub snippet: String,
    /// Exact zero-based, half-open UTF-8 byte spans for the first occurrence of each
    /// distinct query term in the verified source text. These are transient retrieval
    /// provenance: callers must keep them paired with `resource_revision_id` and
    /// `source_content_digest`, and must never resolve them against a newer head.
    pub matched_spans: Vec<ResourceTextMatchSpan>,
    pub matched_term_count: u32,
    pub parser_id: String,
}

/// Keyset position for continuing an indexed Resource search after a bounded scan
/// discarded stale candidates. The Operator binds this position to the authenticated
/// Workspace and the original query/mode/filters before exposing it as an opaque cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceTextSearchPosition {
    pub created_at: String,
    pub resource_id: String,
}

/// Verified indexed-search results plus an optional bounded-scan frontier. A continuation
/// is present whenever more candidates remain after the frontier, including when the
/// current page is full. All current matches examined through that position are included
/// in `items`, while stale candidates are safely omitted. Empty pages with a continuation
/// are valid and allow callers to make progress through long runs of stale candidates.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceTextSearchPage {
    pub items: Vec<ResourceTextSearchRecord>,
    pub continuation: Option<ResourceTextSearchPosition>,
}

/// A source-grounded lexical match into the exact immutable UTF-8 Resource revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ResourceTextMatchSpan {
    pub term: String,
    pub start_utf8_byte: u64,
    pub end_utf8_byte_exclusive: u64,
}

/// Content resolved from one immutable local Resource revision. The provider locator
/// remains inside the storage adapter; callers receive only verified bytes and metadata.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredResourceContent {
    pub summary: ResourceSummary,
    pub content: Vec<u8>,
}

/// Upload lifecycle values are persisted in the same uppercase form used by the
/// Operator API and SQLite contract.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ResourceUploadState {
    Open,
    ContentReceived,
    Committed,
    Failed,
    Expired,
}

/// One accepted, non-empty chunk range using the inclusive offsets exposed by HTTP.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceUploadRange {
    pub start_offset: u64,
    pub end_offset_inclusive: u64,
    pub sha256: String,
}

/// Derived transfer progress. An empty upload has no ranges and a missing offset of
/// zero; this represents a valid zero-byte session without inventing a chunk.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceUploadProgress {
    pub received_ranges: Vec<ResourceUploadRange>,
    pub next_missing_offset: u64,
}

/// Persistent upload-session projection. `context_document` and `folder_import` are
/// optional metadata pinned by an initial Resource upload. Revision uploads instead pin
/// `resource_id`, `expected_resource_version`, and `parent_revision_ids`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceUploadSessionRecord {
    pub upload_id: String,
    pub workspace_id: String,
    pub display_name: String,
    pub media_type: String,
    pub expected_size_bytes: u64,
    /// Legacy schema-v1 sessions may have no digest. Such sessions are retained as
    /// historical records but cannot be resumed or committed under the current contract.
    pub expected_digest: Option<String>,
    pub context_document: Option<Value>,
    #[serde(default)]
    pub folder_import: Option<FolderImportMetadata>,
    pub resource_id: Option<String>,
    pub committed_resource_id: Option<String>,
    pub expected_resource_version: Option<u64>,
    pub parent_revision_ids: Vec<String>,
    pub chunk_size_bytes: u64,
    pub received_ranges: Vec<ResourceUploadRange>,
    pub next_missing_offset: u64,
    pub state: ResourceUploadState,
    pub expires_at: String,
    pub created_at: String,
    /// Revision of the durable lifecycle aggregate. Chunk acceptance does not advance it.
    pub version: u64,
    /// Advances for progress changes and fences concurrent chunk submissions.
    pub progress_version: u64,
}

impl ResourceUploadSessionRecord {
    /// Returns the nested progress value without changing the flat snake_case session
    /// shape used by the Operator API and storage projection.
    pub fn progress(&self) -> ResourceUploadProgress {
        ResourceUploadProgress {
            received_ranges: self.received_ranges.clone(),
            next_missing_offset: self.next_missing_offset,
        }
    }

    /// Validates immutable metadata required by a new desktop/local upload session.
    /// Storage adapters must call this again at their transactional write boundary.
    pub fn validate_initial_metadata(&self) -> Result<(), StoreError> {
        if self.upload_id.trim().is_empty()
            || self.workspace_id.trim().is_empty()
            || self.display_name.trim().is_empty()
            || self.display_name.chars().count() > 240
            || self.media_type.trim().is_empty()
            || self.media_type.len() > 160
            || self.expected_size_bytes > 104_857_600
            || self.chunk_size_bytes != 4_194_304
            || !self
                .expected_digest
                .as_deref()
                .is_some_and(is_sha256_digest)
            || self.state != ResourceUploadState::Open
            || self.resource_id.is_some()
            || self.committed_resource_id.is_some()
            || self.expected_resource_version.is_some()
            || !self.parent_revision_ids.is_empty()
            || self.version != 1
            || self.progress_version != 1
        {
            return Err(StoreError::Invalid(
                "Resource upload initial metadata is invalid".to_owned(),
            ));
        }
        if let Some(folder_import) = &self.folder_import {
            folder_import.validate_for_display_name(&self.display_name)?;
        }
        Ok(())
    }
}

/// A validated HTTP Content-Range. The end is inclusive, including at the API/storage
/// boundary; adapters convert to a half-open range only when writing chunk records.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceUploadContentRange {
    pub start_offset: u64,
    pub end_offset_inclusive: u64,
    pub total_size_bytes: u64,
}

/// Bytes and declared identity for one chunk. `sha256` uses the canonical
/// `sha256:<lowercase hex>` storage form; the HTTP adapter normalizes the raw digest
/// header before constructing this value. `content` is transient input to the local
/// storage adapter and must be persisted through the encrypted temporary-blob path.
#[derive(Clone, PartialEq)]
pub struct ResourceUploadChunkInput {
    pub upload_id: String,
    pub chunk_index: u64,
    pub request_id: String,
    pub content_range: ResourceUploadContentRange,
    pub sha256: String,
    pub content: Vec<u8>,
    pub received_at: String,
    /// Event identity/context for the OPEN -> CONTENT_RECEIVED transition. Storage
    /// supplies the final payload and aggregate revision only when this chunk completes it.
    pub lifecycle_event: EventDraft,
}

/// Stable request identity used to resolve an accepted upload chunk before mutable
/// session admission checks such as expiry or Workspace archival.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceUploadChunkReceiptRequest {
    pub workspace_id: String,
    pub upload_id: String,
    pub request_id: String,
    pub chunk_index: u64,
    pub content_range: ResourceUploadContentRange,
    pub sha256: String,
}

/// Result of atomically finalizing an upload into a Resource and its initial revision.
/// `session` is the committed session projection; the Event and Resource records must
/// become visible in the same transaction as its COMMITTED state.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedResourceUpload {
    pub session: ResourceUploadSessionRecord,
    pub resource: ResourceRecord,
    pub revision: ResourceRevisionRecord,
    pub event: DomainEvent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceInstructionRevisionRecord {
    pub workspace_id: String,
    pub revision: u64,
    pub parent_revisions: Vec<u64>,
    pub content_ref: Value,
    pub content_digest: String,
    pub authored_by: Value,
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct CommittedWorkspaceInstructionRevision {
    pub workspace: Workspace,
    pub instruction_revision: WorkspaceInstructionRevisionRecord,
    pub event: DomainEvent,
}

pub trait ResourceStore: Send + Sync {
    /// Creates a child Resource and immutable provenance edge in one storage transaction.
    /// RequestId replay returns the original committed Resource and edge event.
    fn create_derived_resource(
        &self,
        _commit: DerivedResourceCreateCommit,
    ) -> Result<CommittedDerivedResource, StoreError> {
        Err(StoreError::Invalid(
            "atomic derived Resource publication is unavailable".to_owned(),
        ))
    }

    fn create_resource(
        &self,
        request: WorkspaceCreateRequest,
        resource: ResourceRecord,
        revision: ResourceRevisionRecord,
        event: EventDraft,
        content: Vec<u8>,
    ) -> Result<CommittedResource, StoreError>;

    fn read_resource_content(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<StoredResourceContent>, StoreError>;

    /// Reads canonical Resource metadata without exposing private provider locators.
    fn get_resource_record(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceRecord>, StoreError>;

    /// Reads the canonical Resource plus non-content ContextDocument classification.
    fn get_resource_detail(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceDetailRecord>, StoreError>;

    /// Returns every committed public location observation for a Resource in the selected
    /// Workspace. `None` means the Resource is outside that Workspace or absent; an
    /// existing Resource with no locations returns `Some(Vec::new())`.
    fn list_resource_locations(
        &self,
        workspace_id: &str,
        resource_id: &str,
    ) -> Result<Option<Vec<ResourceLocationViewRecord>>, StoreError>;

    /// Returns one bounded Resource revision page with derived head markers. Revisions
    /// are ordered by immutable append order, which is ancestry-safe because parent rows
    /// must already exist before a child can be inserted. The cursor is the last revision
    /// ID from the preceding page and is scoped to this Workspace and Resource.
    fn list_resource_revisions_page(
        &self,
        workspace_id: &str,
        resource_id: &str,
        after_revision_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResourceRevisionViewRecord>, StoreError>;

    /// Reads the exact `revision_id` or current head when omitted, only after same-Resource
    /// metadata proves the content is within `maximum_bytes`; providers enforce this
    /// before allocating/decrypting content and verify the immutable digest and length.
    fn read_resource_content_bounded(
        &self,
        workspace_id: &str,
        resource_id: &str,
        revision_id: Option<&str>,
        maximum_bytes: u64,
    ) -> Result<Option<StoredResourceContent>, StoreError>;

    /// Search the current managed Resource catalog using bounded metadata fields only.
    /// `query` is a literal substring matched against the display name and media type;
    /// `kind` is an optional exact Resource kind and `freshness` an optional exact
    /// freshness value. Results are workspace-scoped and keyset-paginated in the same
    /// stable order as catalog listing.
    #[allow(clippy::too_many_arguments)]
    fn search_resources_page(
        &self,
        workspace_id: &str,
        query: Option<&str>,
        kind: Option<&str>,
        freshness: Option<&str>,
        after_created_at: Option<&str>,
        after_resource_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ResourceSearchRecord>, StoreError>;

    /// Rebuild the pinned current Resource's local lexical projection from verified
    /// authorized bytes using the active Workspace ResourceIndex key version. The
    /// operation durably replays its typed outcome by RequestId; a revision/digest CAS
    /// prevents stale Library state from targeting a newer head. It never mutates
    /// Resource or Task history.
    fn reindex_resource_text(
        &self,
        _request: ResourceTextIndexRebuildRequest,
    ) -> Result<ResourceTextIndexRebuildResult, StoreError> {
        Err(StoreError::Blob(
            "Resource text reindexing is unsupported by this provider".to_owned(),
        ))
    }

    /// Remove a bounded batch of registered encrypted ResourceIndex snapshots only
    /// after their durable revision references are absent and a deletion fence is set.
    /// Providers must persist reservations before publication and retain DELETING state
    /// when exact-object removal fails so a later Runtime incarnation can retry.
    fn collect_orphan_resource_index_blobs(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<usize, StoreError>;

    /// Remove a bounded batch of registered encrypted Resource content objects only
    /// after every immutable local revision reference is absent and a durable deletion
    /// fence is set. Failed exact-object removal must remain retryable after restart.
    fn collect_orphan_resource_content_blobs(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<usize, StoreError>;

    /// Search revision-scoped encrypted local text indexes. Implementations must enforce
    /// Workspace/current-revision/ContextDocument scope, derive terms using the current
    /// or retained ResourceIndex key version, verify/decrypt the exact indexed snapshot,
    /// and return pinned ResourceRefs. No plaintext fallback is permitted.
    #[allow(clippy::too_many_arguments)]
    fn search_indexed_resource_text(
        &self,
        _workspace_id: &str,
        _query: &str,
        _kind: Option<&str>,
        _freshness: Option<&str>,
        _after_created_at: Option<&str>,
        _after_resource_id: Option<&str>,
        _limit: usize,
    ) -> Result<ResourceTextSearchPage, StoreError> {
        Err(StoreError::Blob(
            "encrypted local Resource text search is unsupported by this provider".to_owned(),
        ))
    }
}

/// Durable resumable-transfer port. Chunk bytes are accepted only after the adapter
/// verifies the declared range/digest and stores them in encrypted temporary blobs.
/// `commit` is responsible for atomically materializing the Resource, revision, event,
/// and committed session state; upload chunks themselves are not domain events.
pub trait ResourceUploadStore: ResourceStore {
    /// Resolve an exact upload-session create before current Workspace/Resource
    /// admission state is checked. Implementations must still recheck the receipt in
    /// the create transaction.
    fn get_create_receipt(
        &self,
        request: &WorkspaceCreateRequest,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError>;

    fn create(
        &self,
        request: WorkspaceCreateRequest,
        session: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError>;

    /// Creates a resumable upload pinned to the complete current Resource head set and
    /// expected Resource aggregate version. Implementations check both inside the same
    /// immediate transaction that creates the upload session/event/receipt.
    fn create_revision(
        &self,
        request: WorkspaceCreateRequest,
        session: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError>;

    fn get(
        &self,
        workspace_id: &str,
        upload_id: &str,
    ) -> Result<Option<ResourceUploadSessionRecord>, StoreError>;

    /// Returns whether this exact chunk request already committed. A mismatched reuse
    /// of RequestId returns IdempotencyConflict. The write path must still recheck atomically.
    fn get_chunk_receipt(
        &self,
        request: &ResourceUploadChunkReceiptRequest,
    ) -> Result<bool, StoreError>;

    /// Loads the exact immutable Resource commit receipt for a committed upload so a
    /// lost response can be replayed even after the Resource head has advanced again.
    fn committed_resource_for_upload(
        &self,
        principal_id: &str,
        upload_id: &str,
    ) -> Result<Option<CommittedResource>, StoreError>;

    /// Resolve a commit retry by the caller's RequestId while retaining the
    /// deterministic per-upload receipt as a recovery alias. If the upload is already
    /// committed and this RequestId is new, the adapter records it against that exact
    /// immutable response; reuse of the RequestId for another upload conflicts.
    fn resolve_commit_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        session: &ResourceUploadSessionRecord,
    ) -> Result<Option<CommittedResource>, StoreError>;

    /// Return a bounded page of sessions whose TTL elapsed and that still need a
    /// durable EXPIRED transition.
    fn list_expired(
        &self,
        now: &str,
        limit: usize,
    ) -> Result<Vec<ResourceUploadSessionRecord>, StoreError>;

    /// Delete a bounded batch of stale encrypted chunk blobs only after the adapter has
    /// fenced new references and confirmed that no chunk receipt points at each object.
    fn collect_orphan_chunks(&self, now: &str, limit: usize) -> Result<usize, StoreError>;

    /// Persist the TTL transition for an upload using optimistic version fencing.
    /// The supplied record is the proposed EXPIRED state; an already terminal or
    /// concurrently changed session is returned/ rejected by the adapter.
    fn expire(
        &self,
        expected_progress_version: u64,
        expired: ResourceUploadSessionRecord,
        event: EventDraft,
    ) -> Result<ResourceUploadSessionRecord, StoreError>;

    fn put_chunk(
        &self,
        chunk: ResourceUploadChunkInput,
    ) -> Result<ResourceUploadSessionRecord, StoreError>;

    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        request: WorkspaceCreateRequest,
        upload_id: &str,
        resource: ResourceRecord,
        revision: ResourceRevisionRecord,
        event: EventDraft,
        upload_status_event: Option<EventDraft>,
        upload_failure_event: Option<EventDraft>,
    ) -> Result<CommittedResourceUpload, StoreError>;
}

pub trait IdempotentWorkspaceStore: WorkspaceStore {
    /// Resolve a committed Workspace mutation by authenticated Principal, RequestId,
    /// and canonical request payload before performing mutable admission checks or
    /// writing candidate aggregate state. The committing transaction must still
    /// recheck this receipt to close concurrent races.
    fn get_workspace_commit_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedWorkspace>, StoreError>;

    /// Resolve an instruction revision's original typed response before callers read
    /// mutable Resource content or reject an archived Workspace. The final write
    /// transaction must still recheck the same receipt for concurrent attempts.
    fn get_workspace_instruction_revision_receipt(
        &self,
        principal_id: &str,
        request_id: &str,
        request_payload: &Value,
    ) -> Result<Option<CommittedWorkspaceInstructionRevision>, StoreError>;

    fn create_workspace_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError>;

    fn commit_workspace_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        expected_version: u64,
        workspace: Workspace,
        event: EventDraft,
    ) -> Result<CommittedWorkspace, StoreError>;

    fn create_workspace_instruction_revision_idempotent(
        &self,
        request: WorkspaceCreateRequest,
        expected_version: u64,
        workspace: Workspace,
        instruction_revision: WorkspaceInstructionRevisionRecord,
        event: EventDraft,
    ) -> Result<CommittedWorkspaceInstructionRevision, StoreError>;
}

impl<T: StateStore + EventStore> WorkspaceStore for T {}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum StoreError {
    /// A principal reused an idempotency key for a different canonical request payload.
    IdempotencyConflict,
    Conflict {
        expected: Option<u64>,
        actual: Option<u64>,
    },
    NotFound,
    Invalid(String),
    Busy,
    UnsupportedSchema(i64),
    CorruptSchema(String),
    Integrity(String),
    /// The storage adapter deliberately refuses to mark an Effect STARTED until the
    /// exact Invocation dispatch, Trust decision, and any required ApprovalUse can be
    /// admitted together. A PROPOSED Effect alone is never dispatch authority.
    DispatchAdmissionUnavailable {
        blockers: Vec<DispatchAdmissionBlocker>,
    },
    WorkspaceNotQuiescent {
        blockers: Vec<WorkspaceArchiveBlocker>,
    },
    LegacyUploadCommitNeedsReview {
        committed_resource_id: Option<String>,
    },
    Blob(String),
    Io(String),
    Database(String),
    ExecutorStopped,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IdempotencyConflict => {
                f.write_str("idempotency key was reused with a different request payload")
            }
            Self::Conflict { expected, actual } => {
                write!(
                    f,
                    "stale aggregate version: expected {expected:?}, found {actual:?}"
                )
            }
            Self::NotFound => f.write_str("record not found"),
            Self::Invalid(message) => write!(f, "invalid storage command: {message}"),
            Self::Busy => f.write_str("storage is busy"),
            Self::UnsupportedSchema(version) => {
                write!(f, "database schema version {version} is unsupported")
            }
            Self::CorruptSchema(message) => write!(f, "database schema is inconsistent: {message}"),
            Self::Integrity(message) => write!(f, "stored data failed integrity checks: {message}"),
            Self::DispatchAdmissionUnavailable { blockers } => {
                write!(f, "Effect dispatch admission is unavailable: {blockers:?}")
            }
            Self::WorkspaceNotQuiescent { blockers } => {
                write!(f, "Workspace archive is blocked: {blockers:?}")
            }
            Self::LegacyUploadCommitNeedsReview {
                committed_resource_id,
            } => write!(
                f,
                "legacy committed upload requires review (Resource: {committed_resource_id:?})"
            ),
            Self::Blob(message) => write!(f, "blob operation failed: {message}"),
            Self::Io(message) => write!(f, "storage I/O failed: {message}"),
            Self::Database(message) => write!(f, "database operation failed: {message}"),
            Self::ExecutorStopped => f.write_str("storage executor stopped"),
        }
    }
}

impl std::error::Error for StoreError {}
