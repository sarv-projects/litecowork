//! Skill definitions, SkillProposal review, demonstration capture, and MCP App
//! sandbox contracts.
//!
//! Authority:
//! - [`docs/CAPABILITY-FABRIC.md`](../../../docs/CAPABILITY-FABRIC.md) — LiteSPM owns
//!   package lifecycle; LiteCowork owns Task-scoped use; Skill text never grants
//!   capabilities or secrets.
//! - [`docs/CAPABILITY-INVOCATIONS.md`](../../../docs/CAPABILITY-INVOCATIONS.md) —
//!   MCP Skill manifest conformance, manifest digest pinning, MCP App frame/CSP/bridge.
//! - [`docs/LEARNING.md`](../../../docs/LEARNING.md) — SkillProposal intake, redaction,
//!   explicit owner review, LiteSPM-owned publication.
//! - [`docs/NETWORK-SECURITY.md`](../../../docs/NETWORK-SECURITY.md) — MCP App sandbox,
//!   exact declared CSP domains, no invented fallback domains.
//! - [`docs/API.md`](../../../docs/API.md) — `/v1/skills`, `/v1/skill-proposals`,
//!   `/v1/demonstrations`, `/v1/discover/*` wire shapes.
//!
//! This module owns deterministic rules only. It never classifies free text, never
//! contacts a package manager, never grants authority, and never publishes a package.
//! LiteSPM's package discovery/installation wire contract is not published in
//! [`docs/CAPABILITY-FABRIC.md`](../../../docs/CAPABILITY-FABRIC.md); every path that
//! would need it is reported as *not qualified* instead of being simulated here.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::coworker_learning::redact_sensitive_content;
use crate::is_sha256_digest;

/// Maximum number of files one pinned Skill manifest may list.
pub const SKILL_MANIFEST_MAX_FILES: usize = 512;
/// Maximum total byte size of the files one pinned Skill manifest may list.
pub const SKILL_MANIFEST_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum number of retained revisions for one Skill.
pub const SKILL_MAX_REVISIONS: usize = 64;
/// Maximum byte length of a Skill title.
pub const SKILL_TITLE_MAX_BYTES: usize = 200;
/// Maximum byte length of a Skill summary.
pub const SKILL_SUMMARY_MAX_BYTES: usize = 2_000;
/// Maximum number of capabilities one Skill revision may declare.
pub const SKILL_DECLARED_CAPABILITY_MAX: usize = 64;
/// Maximum number of typed placeholders one SkillProposal may carry.
pub const SKILL_PLACEHOLDER_MAX: usize = 32;
/// Maximum byte length of one placeholder name.
pub const SKILL_PLACEHOLDER_NAME_MAX_BYTES: usize = 64;
/// Upper bound accepted for a demonstration capture duration policy.
pub const CAPTURE_MAX_POLICY_DURATION_MS: u32 = 1_800_000;
/// Upper bound accepted for a demonstration capture action-count policy.
pub const CAPTURE_MAX_POLICY_ACTIONS: u32 = 1_000;
/// Upper bound accepted for a demonstration capture trace-byte policy.
pub const CAPTURE_MAX_POLICY_TRACE_BYTES: u32 = 5_242_880;
/// Maximum byte length of one MCP App bridge message payload.
pub const APP_BRIDGE_MAX_PAYLOAD_BYTES: usize = 64 * 1024;
/// Maximum byte length of one declared MCP App CSP domain.
pub const APP_CSP_DOMAIN_MAX_BYTES: usize = 255;

/// Canonical blocker code persisted when a pinned Skill no longer matches its
/// approved manifest digest.
pub const SKILL_DRIFT_BLOCKER_CODE: &str = "SKILL_DRIFT_DETECTED";

/// Canonical reason code used whenever the LiteSPM package lifecycle is required
/// but its published contract is unavailable.
pub const PACKAGE_SERVICE_NOT_QUALIFIED: &str = "LITESPM_PACKAGE_SERVICE_NOT_QUALIFIED";

/// Every deterministic rejection this module can produce.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkillGuardError {
    EmptyIdentifier,
    IdentifierTooLong,
    InvalidUri,
    InvalidDigest,
    DuplicateManifestResource,
    TooManyManifestResources,
    ManifestResourceTooLarge,
    ManifestTooLarge,
    EmptyManifest,
    DynamicManifestNotActivatable,
    TitleTooLong,
    SummaryTooLong,
    TooManyDeclaredCapabilities,
    TooManyRevisions,
    RevisionNotFound,
    SkillRevoked,
    SkillSuspended,
    SkillNotActive,
    NoCapabilityGrant,
    GrantScopeMismatch,
    GrantDigestMismatch,
    GrantExpired,
    GrantStatusMismatch,
    CapabilityNotGranted,
    ProposalNotInReview,
    ProposalAlreadyTerminal,
    ProposalRedactionNotPassed,
    ReviewerNotOwner,
    ReviewerNotHuman,
    ReviewerAssuranceTooLow,
    DriftDetected,
    CapturePolicyInvalid,
    CaptureConsentMissing,
    CaptureCapReached,
    CaptureDurationExceeded,
    CaptureEnvironmentClassNotAllowed,
    CaptureEnvironmentMismatch,
    CaptureSessionNotCapturing,
    CaptureSessionTerminal,
    SensitiveRegionDetected,
    TraceTooLarge,
    TooManyActions,
    InvalidEnvironment,
    AppOriginMismatch,
    AppNonceMismatch,
    AppMethodNotAllowed,
    AppPayloadTooLarge,
    AppCredentialInPayload,
    AppFrameExpired,
    AppFrameUnknown,
    AppCspDomainInvalid,
    PackageServiceNotQualified,
    SkillStatusNotAllowed,
    SkillIdentityDuplicate,
}

impl SkillGuardError {
    /// Stable machine-readable reason code.
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::EmptyIdentifier => "EMPTY_IDENTIFIER",
            Self::IdentifierTooLong => "IDENTIFIER_TOO_LONG",
            Self::InvalidUri => "INVALID_URI",
            Self::InvalidDigest => "INVALID_DIGEST",
            Self::DuplicateManifestResource => "DUPLICATE_MANIFEST_RESOURCE",
            Self::TooManyManifestResources => "TOO_MANY_MANIFEST_RESOURCES",
            Self::ManifestResourceTooLarge => "MANIFEST_RESOURCE_TOO_LARGE",
            Self::ManifestTooLarge => "MANIFEST_TOO_LARGE",
            Self::EmptyManifest => "EMPTY_MANIFEST",
            Self::DynamicManifestNotActivatable => "DYNAMIC_MANIFEST_NOT_ACTIVATABLE",
            Self::TitleTooLong => "TITLE_TOO_LONG",
            Self::SummaryTooLong => "SUMMARY_TOO_LONG",
            Self::TooManyDeclaredCapabilities => "TOO_MANY_DECLARED_CAPABILITIES",
            Self::TooManyRevisions => "TOO_MANY_REVISIONS",
            Self::RevisionNotFound => "REVISION_NOT_FOUND",
            Self::SkillRevoked => "SKILL_REVOKED",
            Self::SkillSuspended => "SKILL_SUSPENDED",
            Self::SkillNotActive => "SKILL_NOT_ACTIVE",
            Self::NoCapabilityGrant => "NO_CAPABILITY_GRANT",
            Self::GrantScopeMismatch => "GRANT_SCOPE_MISMATCH",
            Self::GrantDigestMismatch => "GRANT_DIGEST_MISMATCH",
            Self::GrantExpired => "GRANT_EXPIRED",
            Self::GrantStatusMismatch => "GRANT_STATUS_MISMATCH",
            Self::CapabilityNotGranted => "CAPABILITY_NOT_GRANTED",
            Self::ProposalNotInReview => "PROPOSAL_NOT_IN_REVIEW",
            Self::ProposalAlreadyTerminal => "PROPOSAL_ALREADY_TERMINAL",
            Self::ProposalRedactionNotPassed => "PROPOSAL_REDACTION_NOT_PASSED",
            Self::ReviewerNotOwner => "REVIEWER_NOT_OWNER",
            Self::ReviewerNotHuman => "REVIEWER_NOT_HUMAN",
            Self::ReviewerAssuranceTooLow => "REVIEWER_ASSURANCE_TOO_LOW",
            Self::DriftDetected => SKILL_DRIFT_BLOCKER_CODE,
            Self::CapturePolicyInvalid => "CAPTURE_POLICY_INVALID",
            Self::CaptureConsentMissing => "CAPTURE_CONSENT_MISSING",
            Self::CaptureCapReached => "CAPTURE_CAP_REACHED",
            Self::CaptureDurationExceeded => "CAPTURE_DURATION_EXCEEDED",
            Self::CaptureEnvironmentClassNotAllowed => "CAPTURE_ENVIRONMENT_CLASS_NOT_ALLOWED",
            Self::CaptureEnvironmentMismatch => "CAPTURE_ENVIRONMENT_MISMATCH",
            Self::CaptureSessionNotCapturing => "CAPTURE_SESSION_NOT_CAPTURING",
            Self::CaptureSessionTerminal => "CAPTURE_SESSION_TERMINAL",
            Self::SensitiveRegionDetected => "SENSITIVE_REGION_DETECTED",
            Self::TraceTooLarge => "TRACE_TOO_LARGE",
            Self::TooManyActions => "TOO_MANY_ACTIONS",
            Self::InvalidEnvironment => "INVALID_ENVIRONMENT",
            Self::AppOriginMismatch => "APP_ORIGIN_MISMATCH",
            Self::AppNonceMismatch => "APP_NONCE_MISMATCH",
            Self::AppMethodNotAllowed => "APP_METHOD_NOT_ALLOWED",
            Self::AppPayloadTooLarge => "APP_PAYLOAD_TOO_LARGE",
            Self::AppCredentialInPayload => "APP_CREDENTIAL_IN_PAYLOAD",
            Self::AppFrameExpired => "APP_FRAME_EXPIRED",
            Self::AppFrameUnknown => "APP_FRAME_UNKNOWN",
            Self::AppCspDomainInvalid => "APP_CSP_DOMAIN_INVALID",
            Self::PackageServiceNotQualified => PACKAGE_SERVICE_NOT_QUALIFIED,
            Self::SkillStatusNotAllowed => "SKILL_STATUS_NOT_ALLOWED",
            Self::SkillIdentityDuplicate => "SKILL_IDENTITY_DUPLICATE",
        }
    }
}

impl std::fmt::Display for SkillGuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason_code())
    }
}

impl std::error::Error for SkillGuardError {}

/// True when `value` is a bounded, printable identifier.
pub fn is_valid_identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

/// True when `value` is an absolute URI with a scheme and no whitespace.
pub fn is_valid_uri(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 2_048
        && !value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
        && value.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme.starts_with(|c: char| c.is_ascii_lowercase())
                && scheme.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"+-.".contains(&byte)
                })
        })
}

// ---------------------------------------------------------------------------
// MCP Skill manifest conformance
// ---------------------------------------------------------------------------

/// Whether a manifest pins its content or advertises a dynamic tree.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillManifestKind {
    /// Every supporting file is listed with its digest and size.
    Pinned,
    /// The server advertises `dynamic`; it has no content integrity.
    Dynamic,
}

/// One file listed by a pinned Skill manifest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillManifestResource {
    pub uri: String,
    pub digest: String,
    pub size_bytes: u64,
}

/// The advertised manifest of one MCP Skill.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillManifest {
    /// Host-assigned authenticated MCP server identity.
    pub origin_id: String,
    /// The exact advertised `SKILL.md` URI.
    pub skill_uri: String,
    pub kind: SkillManifestKind,
    /// Every supporting file, each listed exactly once.
    pub resources: Vec<SkillManifestResource>,
}

impl SkillManifest {
    /// A dynamic manifest is displayable but never activatable: it carries no
    /// content integrity and therefore no content-bound approval.
    pub const fn is_activatable(&self) -> bool {
        matches!(self.kind, SkillManifestKind::Pinned)
    }
}

/// Validate a pinned or dynamic Skill manifest against the MCP Skills contract.
///
/// A hostile manifest is rejected rather than repaired: duplicated entries, an
/// oversized tree, a malformed digest, or a malformed URI all fail closed.
pub fn validate_skill_manifest(manifest: &SkillManifest) -> Result<(), SkillGuardError> {
    if !is_valid_identifier(&manifest.origin_id) {
        return Err(SkillGuardError::EmptyIdentifier);
    }
    if !is_valid_uri(&manifest.skill_uri) {
        return Err(SkillGuardError::InvalidUri);
    }
    match manifest.kind {
        SkillManifestKind::Dynamic => {
            if !manifest.resources.is_empty() {
                return Err(SkillGuardError::EmptyManifest);
            }
            Ok(())
        }
        SkillManifestKind::Pinned => {
            if manifest.resources.is_empty() {
                return Err(SkillGuardError::EmptyManifest);
            }
            if manifest.resources.len() > SKILL_MANIFEST_MAX_FILES {
                return Err(SkillGuardError::TooManyManifestResources);
            }
            let mut total: u64 = 0;
            let mut seen: Vec<&str> = Vec::with_capacity(manifest.resources.len());
            for resource in &manifest.resources {
                if !is_valid_uri(&resource.uri) {
                    return Err(SkillGuardError::InvalidUri);
                }
                if seen.contains(&resource.uri.as_str()) {
                    return Err(SkillGuardError::DuplicateManifestResource);
                }
                seen.push(resource.uri.as_str());
                if !is_sha256_digest(&resource.digest) {
                    return Err(SkillGuardError::InvalidDigest);
                }
                if resource.size_bytes == 0 || resource.size_bytes > SKILL_MANIFEST_MAX_TOTAL_BYTES
                {
                    return Err(SkillGuardError::ManifestResourceTooLarge);
                }
                total = total.saturating_add(resource.size_bytes);
                if total > SKILL_MANIFEST_MAX_TOTAL_BYTES {
                    return Err(SkillGuardError::ManifestTooLarge);
                }
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Skill definition and revision
// ---------------------------------------------------------------------------

/// The kind of Skill LiteCowork is holding a definition for.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillKind {
    /// A LiteCowork-owned procedural definition produced by an approved proposal.
    LocalProcedure,
    /// A Skill published by an MCP Skills extension server.
    McpSkill,
    /// A component of a LiteSPM-managed package.
    PackageComponent,
}

/// The lifecycle state of a Skill definition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillStatus {
    /// Held for review; never loadable.
    Draft,
    /// Loadable only through a scoped CapabilityGrant.
    Active,
    /// Temporarily not loadable; the definition and its history are retained.
    Suspended,
    /// Permanently not loadable.
    Revoked,
}

impl SkillStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Active => "ACTIVE",
            Self::Suspended => "SUSPENDED",
            Self::Revoked => "REVOKED",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Revoked)
    }
}

/// Where a Skill definition came from.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "origin_kind", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillOrigin {
    /// Derived from an owner-approved SkillProposal in this Workspace.
    LocalProposal { proposal_id: String },
    /// Published by an MCP Skills extension server.
    McpServer {
        server_identity: String,
        skill_uri: String,
    },
    /// A component of a LiteSPM-managed package.
    LiteSpmPackage {
        package_id: String,
        package_version: String,
        package_digest: String,
    },
}

/// The normalized capability identity of one Skill.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillCapabilityRef {
    pub capability_id: String,
    pub identity_kind: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_version: Option<String>,
    pub digest: String,
    pub component: String,
}

/// One immutable revision of a Skill definition.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRevision {
    pub revision: u64,
    pub title: String,
    pub summary: String,
    /// Digest over the pinned manifest (`{origin_id, skill_uri, resources}`).
    pub manifest_digest: String,
    /// Digest of the stored instruction content.
    pub content_digest: String,
    /// Resource reference holding the instruction content. Never inline text.
    pub content_ref: String,
    /// Capability names the procedure asks for. These are a request, never authority.
    pub declared_capabilities: Vec<String>,
    /// Additional declared requirements, for example an Environment class.
    pub declared_requirements: Vec<String>,
    pub origin: SkillOrigin,
    pub created_at: String,
    pub created_by: String,
}

/// The LiteCowork-owned record of one Skill.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRecord {
    pub skill_id: String,
    pub workspace_id: String,
    pub kind: SkillKind,
    pub status: SkillStatus,
    pub capability_ref: SkillCapabilityRef,
    pub current_revision: u64,
    pub revisions: Vec<SkillRevision>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

impl SkillRecord {
    /// The current immutable revision, if the record has one.
    pub fn current_revision_record(&self) -> Option<&SkillRevision> {
        self.revisions
            .iter()
            .find(|revision| revision.revision == self.current_revision)
    }

    /// Validate the record's own shape. Cross-record authority checks live in
    /// [`evaluate_skill_activation`].
    pub fn validate(&self) -> Result<(), SkillGuardError> {
        if !is_valid_identifier(&self.skill_id) || !is_valid_identifier(&self.workspace_id) {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if !is_valid_identifier(&self.capability_ref.capability_id)
            || !is_valid_identifier(&self.capability_ref.source)
            || !is_valid_identifier(&self.capability_ref.component)
        {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if !is_sha256_digest(&self.capability_ref.digest) {
            return Err(SkillGuardError::InvalidDigest);
        }
        if self.revisions.len() > SKILL_MAX_REVISIONS {
            return Err(SkillGuardError::TooManyRevisions);
        }
        if self.current_revision == 0 || self.revisions.is_empty() {
            return Err(SkillGuardError::RevisionNotFound);
        }
        let Some(current) = self.current_revision_record() else {
            return Err(SkillGuardError::RevisionNotFound);
        };
        validate_skill_revision(current)
    }
}

/// Validate one Skill revision's own shape.
pub fn validate_skill_revision(revision: &SkillRevision) -> Result<(), SkillGuardError> {
    if revision.revision == 0 {
        return Err(SkillGuardError::RevisionNotFound);
    }
    if revision.title.is_empty() || revision.title.len() > SKILL_TITLE_MAX_BYTES {
        return Err(SkillGuardError::TitleTooLong);
    }
    if revision.summary.len() > SKILL_SUMMARY_MAX_BYTES {
        return Err(SkillGuardError::SummaryTooLong);
    }
    if !is_sha256_digest(&revision.manifest_digest) || !is_sha256_digest(&revision.content_digest) {
        return Err(SkillGuardError::InvalidDigest);
    }
    if !is_valid_identifier(&revision.content_ref) {
        return Err(SkillGuardError::EmptyIdentifier);
    }
    if revision.declared_capabilities.len() > SKILL_DECLARED_CAPABILITY_MAX {
        return Err(SkillGuardError::TooManyDeclaredCapabilities);
    }
    if revision
        .declared_capabilities
        .iter()
        .any(|capability| !is_valid_identifier(capability))
    {
        return Err(SkillGuardError::EmptyIdentifier);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Skill activation guard
// ---------------------------------------------------------------------------

/// Decide whether one owner-initiated Skill definition write may be persisted.
///
/// A Skill definition is procedural text. Writing one never grants authority:
/// the Skill is only loadable through a scoped CapabilityGrant bound to the exact
/// capability reference *and* the exact manifest digest (see
/// [`evaluate_skill_activation`]).
///
/// The guard therefore fails closed on the lifecycle transition. A newly created
/// Skill is always `DRAFT`; a revision may narrow an existing Skill's status
/// (`ACTIVE` to `SUSPENDED` or `REVOKED`) but may never widen it. No API path can
/// therefore promote a definition straight into the loadable state, and a
/// definition that changes its manifest digest stops matching the grant that
/// pinned the previous revision.
///
/// The returned status is the status that may be persisted. It is never the
/// requested one when the request was refused.
pub fn evaluate_skill_definition_write(
    current: Option<&SkillRecord>,
    requested_status: SkillStatus,
) -> Result<SkillStatus, SkillGuardError> {
    match current {
        None => {
            if requested_status != SkillStatus::Draft {
                return Err(SkillGuardError::SkillStatusNotAllowed);
            }
            Ok(SkillStatus::Draft)
        }
        Some(current) => {
            if requested_status == SkillStatus::Active && current.status != SkillStatus::Active {
                return Err(SkillGuardError::SkillStatusNotAllowed);
            }
            Ok(requested_status)
        }
    }
}

/// The CapabilityGrant that authorizes loading one Skill.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillActivationGrant {
    pub grant_id: String,
    /// The exact `capability_ref_key_digest` the grant is bound to.
    pub capability_ref: String,
    /// The manifest digest the grant is bound to.
    pub manifest_digest: String,
    /// `CONVERSATION`, `TASK_PLANNING`, or `ATTEMPT_EXECUTION`.
    pub scope: String,
    /// `ACTIVE`, `REVOKED`, or `EXPIRED`.
    pub status: String,
    pub allowed_operations: Vec<String>,
    pub expires_at: Option<String>,
}

/// The proven authorization for loading one Skill revision.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillActivation {
    pub skill_id: String,
    pub revision: u64,
    pub manifest_digest: String,
    pub grant_id: String,
    pub scope: String,
    pub content_ref: String,
    pub content_digest: String,
}

/// Prove that one Skill revision may be loaded now.
///
/// A Skill is procedural text. It never carries authority: the grant bound to the
/// exact capability reference *and* the exact manifest digest decides which
/// capabilities the procedure may use, and every capability the revision declares
/// must already be inside that grant.
pub fn evaluate_skill_activation(
    skill: &SkillRecord,
    grant: Option<&SkillActivationGrant>,
    capability_ref_key_digest: &str,
    now: &str,
) -> Result<SkillActivation, SkillGuardError> {
    skill.validate()?;
    match skill.status {
        SkillStatus::Revoked => return Err(SkillGuardError::SkillRevoked),
        SkillStatus::Suspended => return Err(SkillGuardError::SkillSuspended),
        SkillStatus::Draft => return Err(SkillGuardError::SkillNotActive),
        SkillStatus::Active => {}
    }
    let revision = skill
        .current_revision_record()
        .ok_or(SkillGuardError::RevisionNotFound)?;
    let Some(grant) = grant else {
        return Err(SkillGuardError::NoCapabilityGrant);
    };
    if grant.status != "ACTIVE" {
        return Err(SkillGuardError::GrantStatusMismatch);
    }
    if let Some(expires_at) = grant.expires_at.as_deref()
        && expires_at <= now
    {
        return Err(SkillGuardError::GrantExpired);
    }
    if grant.capability_ref != capability_ref_key_digest {
        return Err(SkillGuardError::GrantScopeMismatch);
    }
    if grant.manifest_digest != revision.manifest_digest {
        return Err(SkillGuardError::GrantDigestMismatch);
    }
    for capability in &revision.declared_capabilities {
        if !grant
            .allowed_operations
            .iter()
            .any(|allowed| allowed == capability)
        {
            return Err(SkillGuardError::CapabilityNotGranted);
        }
    }
    Ok(SkillActivation {
        skill_id: skill.skill_id.clone(),
        revision: revision.revision,
        manifest_digest: revision.manifest_digest.clone(),
        grant_id: grant.grant_id.clone(),
        scope: grant.scope.clone(),
        content_ref: revision.content_ref.clone(),
        content_digest: revision.content_digest.clone(),
    })
}

// ---------------------------------------------------------------------------
// SkillProposal
// ---------------------------------------------------------------------------

/// Where a SkillProposal came from.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillProposalSource {
    /// A demonstrated workflow captured with explicit owner consent.
    Demonstration,
    /// A proposal produced by the learning pipeline.
    LearningCandidate,
    /// Authored directly by the owner.
    OwnerAuthored,
}

/// The lifecycle state of a SkillProposal.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillProposalStatus {
    /// Captured but not yet reviewed.
    Draft,
    /// Waiting for an explicit owner decision.
    Review,
    /// The owner approved the draft. Publication is still LiteSPM-owned.
    Approved,
    /// The owner rejected the draft.
    Rejected,
    /// A LiteSPM-managed package published this draft.
    Published,
}

impl SkillProposalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::Review => "REVIEW",
            Self::Approved => "APPROVED",
            Self::Rejected => "REJECTED",
            Self::Published => "PUBLISHED",
        }
    }

    /// A proposal that can no longer change.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Rejected | Self::Published)
    }

    /// A proposal on which no further owner review is possible.
    ///
    /// An approved proposal is closed for review even though package
    /// publication is still outstanding: publication is LiteSPM-owned and a
    /// second owner approval would not change anything.
    pub const fn is_review_closed(self) -> bool {
        matches!(self, Self::Approved | Self::Rejected | Self::Published)
    }
}

/// The result of scanning a proposed procedure body.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillRedactionStatus {
    /// The body has not been scanned yet.
    Pending,
    /// The body was scanned and carries no forbidden material.
    Passed,
    /// The body still carries forbidden material and must not be published.
    Failed,
}

/// The kind of a typed placeholder extracted from a captured demonstration.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillPlaceholderKind {
    /// A filesystem path observed during the demonstration.
    Path,
    /// A URL observed during the demonstration.
    Url,
    /// A domain-specific identifier observed during the demonstration.
    Identifier,
    /// A literal value that the procedure must not carry.
    Literal,
}

impl SkillPlaceholderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Path => "PATH",
            Self::Url => "URL",
            Self::Identifier => "IDENTIFIER",
            Self::Literal => "LITERAL",
        }
    }
}

/// One typed placeholder that replaces an observed task-specific value.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPlaceholder {
    pub name: String,
    pub kind: SkillPlaceholderKind,
    /// A non-secret example of the observed shape. Never the original secret.
    pub sample: Option<String>,
}

/// The summary of the redaction pass over a proposed procedure body.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRedactionSummary {
    pub status: SkillRedactionStatus,
    pub redacted_spans: u32,
    /// Stable reason codes only. No matched secret bytes are ever retained.
    pub finding_codes: Vec<String>,
    /// Digest of the redacted body that was actually stored.
    pub redacted_digest: String,
}

/// The observed drift between an approved manifest and a later observation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDrift {
    pub expected_manifest_digest: String,
    pub observed_manifest_digest: String,
    /// URIs whose digest changed. Names only; no content.
    pub drifted_resources: Vec<String>,
    pub detected_at: String,
}

/// The LiteCowork-owned SkillProposal record.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProposalRecord {
    pub proposal_id: String,
    pub workspace_id: String,
    pub source: SkillProposalSource,
    pub source_task_id: String,
    pub source_artifact_id: String,
    /// Resource reference holding the redacted draft body.
    pub draft_resource_ref: String,
    /// Digest of the redacted draft body.
    pub draft_digest: String,
    pub redaction: SkillRedactionSummary,
    /// Typed placeholders that replaced task-specific values.
    pub placeholders: Vec<SkillPlaceholder>,
    /// Capability names the procedure asks for. Never authority.
    pub declared_capabilities: Vec<String>,
    pub status: SkillProposalStatus,
    pub proposed_by: String,
    pub approved_by: Option<String>,
    pub published_capability_ref: Option<String>,
    pub drift: Option<SkillDrift>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

impl SkillProposalRecord {
    /// Validate the record's own shape.
    pub fn validate(&self) -> Result<(), SkillGuardError> {
        if !is_valid_identifier(&self.proposal_id)
            || !is_valid_identifier(&self.workspace_id)
            || !is_valid_identifier(&self.source_task_id)
            || !is_valid_identifier(&self.source_artifact_id)
            || !is_valid_identifier(&self.draft_resource_ref)
        {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if !is_sha256_digest(&self.draft_digest) {
            return Err(SkillGuardError::InvalidDigest);
        }
        if self.placeholders.len() > SKILL_PLACEHOLDER_MAX {
            return Err(SkillGuardError::TooManyDeclaredCapabilities);
        }
        for placeholder in &self.placeholders {
            if placeholder.name.is_empty()
                || placeholder.name.len() > SKILL_PLACEHOLDER_NAME_MAX_BYTES
                || !placeholder
                    .name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return Err(SkillGuardError::EmptyIdentifier);
            }
        }
        if self.declared_capabilities.len() > SKILL_DECLARED_CAPABILITY_MAX {
            return Err(SkillGuardError::TooManyDeclaredCapabilities);
        }
        Ok(())
    }
}

/// The authenticated owner who is deciding a proposal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProposalReviewer {
    pub principal_id: String,
    /// `USER` for a human owner; every other kind is a machine.
    pub principal_kind: String,
    /// `APPROVE_SAFE` or `APPROVE_HIGH`.
    pub assurance_level: String,
}

/// The decision an owner took on a proposal.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SkillProposalDecision {
    Approve,
    Reject,
}

/// What one review decision produced.
///
/// An approval never installs a package, never activates a Skill, and never
/// grants authority. Publication stays with LiteSPM, and the LiteSPM package
/// contract is not published, so publication is reported as blocked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProposalReviewOutcome {
    pub proposal_id: String,
    pub status: SkillProposalStatus,
    pub reviewed_by: String,
    pub reviewed_at: String,
    /// Always `None`: a draft can never enable itself.
    pub activated_skill_id: Option<String>,
    /// The reason publication cannot proceed yet.
    pub publication_blocker: Option<String>,
}

/// Decide one SkillProposal.
///
/// The reviewer must be the authenticated Workspace owner acting as a human with
/// sufficient assurance. A service, runtime, or agent may never approve a
/// proposal, and no path here approves automatically.
pub fn evaluate_skill_proposal_review(
    proposal: &SkillProposalRecord,
    owner_principal_id: &str,
    reviewer: &SkillProposalReviewer,
    decision: SkillProposalDecision,
    now: &str,
) -> Result<SkillProposalReviewOutcome, SkillGuardError> {
    proposal.validate()?;
    if reviewer.principal_id != owner_principal_id {
        return Err(SkillGuardError::ReviewerNotOwner);
    }
    if reviewer.principal_kind != "USER" {
        return Err(SkillGuardError::ReviewerNotHuman);
    }
    if !matches!(
        reviewer.assurance_level.as_str(),
        "APPROVE_SAFE" | "APPROVE_HIGH"
    ) {
        return Err(SkillGuardError::ReviewerAssuranceTooLow);
    }
    match proposal.status {
        SkillProposalStatus::Review => {}
        SkillProposalStatus::Approved
        | SkillProposalStatus::Rejected
        | SkillProposalStatus::Published => {
            return Err(SkillGuardError::ProposalAlreadyTerminal);
        }
        SkillProposalStatus::Draft => return Err(SkillGuardError::ProposalNotInReview),
    }
    // A proposal may only be approved when its redaction actually passed. A
    // pending or failed redaction is never approvable: an unredacted draft
    // must not reach a package or an owner's approval.
    if proposal.redaction.status != SkillRedactionStatus::Passed {
        return Err(SkillGuardError::ProposalRedactionNotPassed);
    }
    if proposal.drift.is_some() {
        return Err(SkillGuardError::DriftDetected);
    }
    let (status, publication_blocker) = match decision {
        SkillProposalDecision::Approve => (
            SkillProposalStatus::Approved,
            // LiteSPM owns package publication and its wire contract is not
            // published, so an approval cannot publish anything yet.
            Some(PACKAGE_SERVICE_NOT_QUALIFIED.to_owned()),
        ),
        SkillProposalDecision::Reject => (SkillProposalStatus::Rejected, None),
    };
    Ok(SkillProposalReviewOutcome {
        proposal_id: proposal.proposal_id.clone(),
        status,
        reviewed_by: reviewer.principal_id.clone(),
        reviewed_at: now.to_owned(),
        activated_skill_id: None,
        publication_blocker,
    })
}

/// Detect drift between an approved manifest digest and a later observation.
///
/// A changed manifest revokes the prior approval and requires a new review; the
/// canonical blocker code is [`SKILL_DRIFT_BLOCKER_CODE`].
pub fn detect_skill_drift(
    expected_manifest_digest: &str,
    observed_manifest_digest: &str,
    drifted_resources: Vec<String>,
    detected_at: &str,
) -> Option<SkillDrift> {
    if expected_manifest_digest == observed_manifest_digest {
        return None;
    }
    Some(SkillDrift {
        expected_manifest_digest: expected_manifest_digest.to_owned(),
        observed_manifest_digest: observed_manifest_digest.to_owned(),
        drifted_resources,
        detected_at: detected_at.to_owned(),
    })
}

// ---------------------------------------------------------------------------
// Demonstration capture
// ---------------------------------------------------------------------------

/// What a capture does when a sensitive region is detected.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SensitiveRegionPolicy {
    /// Stop appending observations and wait for an explicit owner resume.
    PauseOnDetection,
    /// Keep recording but drop the sensitive fields.
    OmitSensitiveFields,
}

impl SensitiveRegionPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PauseOnDetection => "PAUSE_ON_DETECTION",
            Self::OmitSensitiveFields => "OMIT_SENSITIVE_FIELDS",
        }
    }
}

/// The immutable policy one demonstration capture runs under.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationCapturePolicy {
    pub max_duration_ms: u32,
    pub max_actions: u32,
    pub max_trace_bytes: u32,
    /// `BROWSER` or `DESKTOP`.
    pub allowed_environment_class: String,
    pub sensitive_region_policy: SensitiveRegionPolicy,
}

impl DemonstrationCapturePolicy {
    /// Validate the policy bounds. A policy is immutable once a capture starts.
    pub fn validate(&self) -> Result<(), SkillGuardError> {
        if self.max_duration_ms == 0 || self.max_duration_ms > CAPTURE_MAX_POLICY_DURATION_MS {
            return Err(SkillGuardError::CapturePolicyInvalid);
        }
        if self.max_actions == 0 || self.max_actions > CAPTURE_MAX_POLICY_ACTIONS {
            return Err(SkillGuardError::CapturePolicyInvalid);
        }
        if self.max_trace_bytes == 0 || self.max_trace_bytes > CAPTURE_MAX_POLICY_TRACE_BYTES {
            return Err(SkillGuardError::CapturePolicyInvalid);
        }
        if !matches!(
            self.allowed_environment_class.as_str(),
            "BROWSER" | "DESKTOP"
        ) {
            return Err(SkillGuardError::CaptureEnvironmentClassNotAllowed);
        }
        Ok(())
    }
}

/// The explicit owner consent a capture requires.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationCaptureConsent {
    pub granted_by_principal_id: String,
    pub granted_at: String,
    /// `SEMANTIC_CAPTURE`.
    pub scope: String,
}

impl DemonstrationCaptureConsent {
    /// Consent is present only when an authenticated owner granted semantic capture.
    pub fn is_present(&self) -> bool {
        !self.granted_by_principal_id.trim().is_empty()
            && self.scope == "SEMANTIC_CAPTURE"
            && !self.granted_at.trim().is_empty()
    }
}

/// The lifecycle state of one demonstration capture.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DemonstrationStatus {
    Created,
    Capturing,
    Paused,
    Review,
    Converted,
    Aborted,
}

impl DemonstrationStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "CREATED",
            Self::Capturing => "CAPTURING",
            Self::Paused => "PAUSED",
            Self::Review => "REVIEW",
            Self::Converted => "CONVERTED",
            Self::Aborted => "ABORTED",
        }
    }

    /// A capture that can no longer record.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Converted | Self::Aborted)
    }
}

/// One semantic action observed during a demonstration.
///
/// Raw screen coordinates are never the authority for a step: an action carries
/// the semantic target it acted on, and the coordinate is only an optional hint.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationAction {
    pub sequence: u32,
    /// The semantic action kind, for example `click` or `type`.
    pub kind: String,
    /// The semantic target the action acted on.
    pub target: String,
    /// The observed value, when the action produced one.
    pub value: Option<String>,
    /// True when the observation landed in a sensitive region.
    pub sensitive: bool,
    /// Optional pointer hint. Never the sole authority for the step.
    pub coordinate_hint: Option<String>,
}

impl DemonstrationAction {
    /// The same observation with its sensitive fields removed.
    ///
    /// The observed value and the pointer hint are dropped. The semantic kind
    /// and target stay, because a procedure is reconstructed from semantics and
    /// never from a pointer position.
    pub fn without_sensitive_fields(&self) -> Self {
        Self {
            sequence: self.sequence,
            kind: self.kind.clone(),
            target: self.target.clone(),
            value: None,
            sensitive: true,
            coordinate_hint: None,
        }
    }

    /// The number of bytes this observation occupies in the bounded trace.
    pub fn trace_bytes(&self) -> u32 {
        serde_json::to_vec(self)
            .map(|bytes| bytes.len() as u32)
            .unwrap_or(0)
    }
}

/// The bounded trace one capture produced.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationTrace {
    pub actions: Vec<DemonstrationAction>,
    pub trace_bytes: u32,
    pub started_at: String,
    pub ended_at: String,
}

include!("skill_parts/part01.rs");
