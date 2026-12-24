// Review-only domain signatures. Decode and validate wire constraints first.
pub enum Disabled {
    False,
}
pub struct Scope {
    pub workspace_id: String,
    pub principal_id: String,
}
pub struct Mutation {
    pub idempotency_key: String,
    pub expected_version: u64,
}
pub struct PreviewKey {
    pub idempotency_key: String,
}
pub struct Failure {
    pub code: String,
    pub retryable: bool,
    pub correlation_id: String,
}
pub enum SuggestionRankReasonCodesItem {
    Deadline,
    Dependency,
    StaleOutput,
    Goal,
    Change,
    Unfinished,
    Risk,
}
pub struct SuggestionRank {
    pub workspace_id: String,
    pub version: u64,
    pub suggestion_id: String,
    pub suggestion_version: u64,
    pub evidence_revision: u64,
    pub reason_codes: Vec<SuggestionRankReasonCodesItem>,
    pub rank: u64,
    pub expires_at: String,
}
pub struct ProgramLimits {
    pub cpu_ms: u64,
    pub elapsed_ms: u64,
    pub heap_bytes: u64,
    pub io_bytes: u64,
    pub calls: u64,
    pub parallelism: u64,
}
pub struct ProgramStart {
    pub program_resource_id: String,
    pub resource_revision: u64,
    pub program_sha256: String,
    pub activation_ids: Vec<String>,
    pub limits: ProgramLimits,
}
pub enum ProgramViewRestore {
    None,
    Available,
    Quarantined,
    ReviewRequired,
}
pub struct ProgramView {
    pub workspace_id: String,
    pub version: u64,
    pub invocation_id: String,
    pub program_sha256: String,
    pub engine_revision: String,
    pub journal_sequence: u64,
    pub checkpoint_id: Option<String>,
    pub restore: ProgramViewRestore,
}
pub enum ProgramControl {
    Cancel {},
    Resume {
        checkpoint_id: String,
        reviewed_posture_sha256: String,
    },
}
pub enum CoverageGoal {
    Count {
        target: u64,
    },
    Manifest {
        manifest_id: String,
        manifest_sha256: String,
    },
}
pub enum CorpusRequestUnit {
    Article,
    File,
    Page,
    WebState,
}
pub struct CorpusRequest {
    pub unit: CorpusRequestUnit,
    pub goal: CoverageGoal,
    pub rubric_revision: u64,
    pub scope_manifest_id: String,
    pub worker_limit: u64,
}
pub enum Inspection {
    Discovered {},
    Screened {},
    Partial {
        gap_ref: String,
    },
    Blocked {
        reason_ref: String,
    },
    Inspected {
        content_sha256: String,
        span_receipt_id: String,
        analysis_receipt_id: String,
    },
}
pub enum ClaimRelation {
    Support,
    Contradict,
    Qualify,
}
pub enum ClaimBasis {
    Observed,
    Tested,
    Reported,
    Promotional,
}
pub struct Claim {
    pub claim_id: String,
    pub unit_revision_id: String,
    pub span_ref: String,
    pub relation: ClaimRelation,
    pub basis: ClaimBasis,
}
pub enum CoverageVerdict {
    Partial,
    Complete,
}
pub struct Coverage {
    pub workspace_id: String,
    pub version: u64,
    pub corpus_id: String,
    pub task_id: String,
    pub request_revision: u64,
    pub required: u64,
    pub inspected_unique: u64,
    pub blocked: u64,
    pub duplicates: u64,
    pub missing_strata: u64,
    pub ledger_digest: String,
    pub verdict: CoverageVerdict,
}
pub enum Balance {
    Unknown {},
    Estimated {
        remaining: u64,
        observed_at: String,
        expires_at: String,
    },
    Confirmed {
        remaining: u64,
        observed_at: String,
        expires_at: String,
    },
}
pub enum ConstraintKind {
    Pool,
    AppCap,
    LocalBudget,
}
pub struct Constraint {
    pub kind: ConstraintKind,
    pub constraint_id: String,
    pub unit: String,
    pub window_id: String,
    pub balance: Balance,
}
pub enum EntitlementViewEligibility {
    Eligible,
    Ineligible,
    Unknown,
}
pub struct EntitlementView {
    pub workspace_id: String,
    pub version: u64,
    pub agent_binding_id: String,
    pub account_ref: String,
    pub route_id: String,
    pub entitlement_ref: Option<String>,
    pub policy_revision: String,
    pub eligibility: EntitlementViewEligibility,
    pub constraints: Vec<Constraint>,
    pub consent_required: bool,
}
pub struct ImportPreview {
    pub resource_id: String,
    pub revision: u64,
    pub archive_sha256: String,
    pub selection_digest: String,
    pub include_instructions: bool,
    pub include_knowledge: bool,
}
pub enum ImportControl {
    Confirm { reviewed_manifest_sha256: String },
    Resume { reviewed_manifest_sha256: String },
    Cancel {},
}
pub enum ImportViewPhase {
    Preview,
    Staging,
    Paused,
    Published,
    Cancelled,
    Failed,
}
pub struct ImportView {
    pub workspace_id: String,
    pub version: u64,
    pub import_id: String,
    pub manifest_sha256: String,
    pub phase: ImportViewPhase,
    pub scanned: u64,
    pub imported: u64,
    pub reused: u64,
    pub excluded: u64,
    pub unsupported: u64,
    pub failed: u64,
    pub unresolved: u64,
    pub routines_enabled: Disabled,
}
pub enum FormatCheckOutcome {
    Pass,
    Fail,
    Unavailable,
}
pub struct FormatCheck {
    pub check_id: String,
    pub outcome: FormatCheckOutcome,
    pub evidence_id: String,
}
pub enum FormatReportVerdict {
    Pass,
    Fail,
    Incomplete,
}
pub struct FormatReport {
    pub workspace_id: String,
    pub version: u64,
    pub artifact_id: String,
    pub artifact_version: u64,
    pub content_sha256: String,
    pub engine_revision: String,
    pub profile_revision: String,
    pub checks: Vec<FormatCheck>,
    pub verdict: FormatReportVerdict,
}
pub enum CheckpointTarget {
    Conversation {
        conversation_id: String,
        generation: u64,
    },
    Task {
        task_id: String,
        lease_generation: u64,
    },
    Program {
        invocation_id: String,
        journal_sequence: u64,
    },
}
pub enum RestoreReviewDecision {
    Ready,
    Denied,
    Reconcile,
    Quarantined,
}
pub struct RestoreReview {
    pub workspace_id: String,
    pub version: u64,
    pub checkpoint_id: String,
    pub target: CheckpointTarget,
    pub snapshot_sha256: String,
    pub posture_sha256: String,
    pub policy_revision: String,
    pub decision: RestoreReviewDecision,
    pub expires_at: String,
}
pub struct RestoreCommand {
    pub review_version: u64,
    pub snapshot_sha256: String,
    pub posture_sha256: String,
}
pub enum RestoreReceiptOutcome {
    Pending,
    Restored,
    Blocked,
}
pub struct RestoreReceipt {
    pub workspace_id: String,
    pub version: u64,
    pub checkpoint_id: String,
    pub attempt_ref: String,
    pub outcome: RestoreReceiptOutcome,
}
pub struct PerformanceRun {
    pub build_digest: String,
    pub fixture_digest: String,
    pub host_profile: String,
    pub cold_ms: Vec<u64>,
    pub warm_ms: Vec<u64>,
    pub idle_shell_bytes: u64,
    pub daemon_bytes: u64,
    pub provider_bytes: u64,
    pub input_samples: u64,
    pub input_p95_us: u64,
    pub turns: u64,
    pub file_entries: u64,
    pub lost_inputs: u64,
}
pub trait Suggestions {
    fn get_suggestion_rank(
        &self,
        scope: &Scope,
        suggestion_id: &str,
    ) -> Result<SuggestionRank, Failure>;
}
pub trait Programs {
    fn start_task_program(
        &self,
        scope: &Scope,
        task_id: &str,
        key: &Mutation,
        body: ProgramStart,
    ) -> Result<ProgramView, Failure>;
    fn get_invocation_program(
        &self,
        scope: &Scope,
        invocation_id: &str,
    ) -> Result<ProgramView, Failure>;
    fn control_invocation_program(
        &self,
        scope: &Scope,
        invocation_id: &str,
        key: &Mutation,
        body: ProgramControl,
    ) -> Result<ProgramView, Failure>;
}
pub trait Research {
    fn create_research_corpus(
        &self,
        scope: &Scope,
        task_id: &str,
        key: &Mutation,
        body: CorpusRequest,
    ) -> Result<Coverage, Failure>;
    fn get_research_coverage(&self, scope: &Scope, corpus_id: &str) -> Result<Coverage, Failure>;
}
pub trait Usage {
    fn get_binding_entitlement(
        &self,
        scope: &Scope,
        agent_binding_id: &str,
    ) -> Result<EntitlementView, Failure>;
}
pub trait Migration {
    fn create_import_preview(
        &self,
        scope: &Scope,
        key: &PreviewKey,
        body: ImportPreview,
    ) -> Result<ImportView, Failure>;
    fn get_import_progress(&self, scope: &Scope, import_id: &str) -> Result<ImportView, Failure>;
    fn control_import(
        &self,
        scope: &Scope,
        import_id: &str,
        key: &Mutation,
        body: ImportControl,
    ) -> Result<ImportView, Failure>;
}
pub trait Formats {
    fn get_artifact_validation(
        &self,
        scope: &Scope,
        artifact_id: &str,
        version: u64,
    ) -> Result<FormatReport, Failure>;
}
pub trait Recovery {
    fn get_checkpoint_review(
        &self,
        scope: &Scope,
        checkpoint_id: &str,
    ) -> Result<RestoreReview, Failure>;
    fn restore_checkpoint(
        &self,
        scope: &Scope,
        checkpoint_id: &str,
        key: &Mutation,
        body: RestoreCommand,
    ) -> Result<RestoreReceipt, Failure>;
}
