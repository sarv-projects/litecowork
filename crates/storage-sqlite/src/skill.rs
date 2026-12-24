//! Skill, SkillProposal, and demonstration-capture persistence through the
//! bounded SQLite writer.
//!
//! Authority: [`docs/CAPABILITY-FABRIC.md`](../../../docs/CAPABILITY-FABRIC.md),
//! [`docs/CAPABILITY-INVOCATIONS.md`](../../../docs/CAPABILITY-INVOCATIONS.md),
//! [`docs/LEARNING.md`](../../../docs/LEARNING.md), and
//! [`docs/API.md`](../../../docs/API.md).
//!
//! The Skill, SkillProposal, and DemonstrationSession aggregates are stored in
//! the shared `aggregate_snapshots` projection with their canonical
//! `domain_events`, an idempotency receipt, and an audit record written in the
//! same transaction. No package-manager table, provider gateway, or second
//! planner is created here: LiteSPM owns package lifecycle and its wire
//! contract is not published, so nothing in this adapter installs, invokes, or
//! publishes a package.

use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use storage_core::{
    DemonstrationAction, DemonstrationSessionRecord, DemonstrationStatus, McpAppFrameRecord,
    SkillGuardError, SkillProposalDecision, SkillProposalRecord, SkillProposalReviewer,
    SkillProposalStatus, SkillRecord, evaluate_skill_proposal_review,
};

const SKILL_ENTITY: &str = "skill";
const SKILL_PROPOSAL_ENTITY: &str = "skill_proposal";
const DEMONSTRATION_ENTITY: &str = "demonstration_session";
const APP_FRAME_ENTITY: &str = "mcp_app_frame";

const SKILL_MEDIA_TYPE: &str = "application/vnd.litecowork.skill+json";
const SKILL_PROPOSAL_MEDIA_TYPE: &str = "application/vnd.litecowork.skill-proposal+json";
const DEMONSTRATION_MEDIA_TYPE: &str = "application/vnd.litecowork.demonstration+json";
const APP_FRAME_MEDIA_TYPE: &str = "application/vnd.litecowork.mcp-app-frame+json";

const MAX_PAGE_LIMIT: usize = 200;

/// The event context one mutation commits with.
#[derive(Clone, Debug)]
pub struct SkillEventContext {
    pub event_id: String,
    pub origin_runtime_id: String,
    pub hlc_timestamp: String,
    pub correlation_id: String,
    pub causation_id: Option<String>,
    pub recorded_at: String,
}

/// One committed Skill revision with its canonical event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedSkill {
    pub skill: SkillRecord,
    pub event: DomainEvent,
    pub replayed: bool,
}

/// One committed SkillProposal with its canonical event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedSkillProposal {
    pub proposal: SkillProposalRecord,
    pub event: DomainEvent,
    pub replayed: bool,
}

/// One committed demonstration session with its canonical event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedDemonstrationSession {
    pub session: DemonstrationSessionRecord,
    pub event: DomainEvent,
    pub replayed: bool,
}

/// One committed host-issued MCP App frame with its canonical event.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommittedAppFrame {
    pub frame: McpAppFrameRecord,
    pub event: DomainEvent,
    pub replayed: bool,
}

/// The request that commits one host-issued MCP App frame.
#[derive(Clone, Debug)]
pub struct AppFrameCreateRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub frame: McpAppFrameRecord,
}

/// A committed receipt that can be replayed with its `replayed` flag set.
trait Replayable {
    fn mark_replayed(&mut self);
}

impl Replayable for CommittedSkill {
    fn mark_replayed(&mut self) {
        self.replayed = true;
    }
}

impl Replayable for CommittedSkillProposal {
    fn mark_replayed(&mut self) {
        self.replayed = true;
    }
}

impl Replayable for CommittedDemonstrationSession {
    fn mark_replayed(&mut self) {
        self.replayed = true;
    }
}

impl Replayable for CommittedAppFrame {
    fn mark_replayed(&mut self) {
        self.replayed = true;
    }
}

/// A bounded page of one aggregate kind.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPage {
    pub items: Vec<SkillRecord>,
    pub next: Option<(String, String)>,
}

/// A bounded page of SkillProposals.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProposalPage {
    pub items: Vec<SkillProposalRecord>,
    pub next: Option<(String, String)>,
}

/// A bounded page of demonstration sessions.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationSessionPage {
    pub items: Vec<DemonstrationSessionRecord>,
    pub next: Option<(String, String)>,
}

/// The request that commits one Skill revision.
#[derive(Clone, Debug)]
pub struct SkillMutationRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    /// The optimistic concurrency check. `None` creates the Skill.
    pub expected_version: Option<u64>,
    pub skill: SkillRecord,
}

/// The request that creates one SkillProposal.
#[derive(Clone, Debug)]
pub struct SkillProposalCreateRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub proposal: SkillProposalRecord,
}

/// The request that records one owner decision on a SkillProposal.
#[derive(Clone, Debug)]
pub struct SkillProposalReviewRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub proposal_id: String,
    pub expected_version: u64,
    pub decision: SkillProposalDecision,
    pub reviewer: SkillProposalReviewer,
}

/// The request that creates one demonstration capture session.
#[derive(Clone, Debug)]
pub struct DemonstrationCreateRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub session: DemonstrationSessionRecord,
}

/// The owner-controlled lifecycle change on one capture session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemonstrationTransition {
    Pause,
    Resume,
    Abort,
}

impl DemonstrationTransition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "PAUSE",
            Self::Resume => "RESUME",
            Self::Abort => "ABORT",
        }
    }
}

/// The request that applies one lifecycle change to a capture session.
#[derive(Clone, Debug)]
pub struct DemonstrationTransitionRequest {
    pub principal_id: String,
    pub workspace_id: String,
    pub request_id: String,
    pub request_payload: Value,
    pub session_id: String,
    pub expected_version: u64,
    pub transition: DemonstrationTransition,
}

/// The request that appends one observed action to a capture session.
///
/// Only a qualified capture provider inside this Runtime may append
/// observations. The session's consent, Environment, status, and caps are all
/// re-checked inside the same transaction.
#[derive(Clone, Debug)]
pub struct DemonstrationAppendRequest {
    pub workspace_id: String,
    pub session_id: String,
    pub environment_id: String,
    pub action: DemonstrationAction,
    pub now: String,
}

/// The result of appending one observed action.
// Boxing `session` would change this re-exported enum's shape for apps/litecoworkd.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemonstrationAppendOutcome {
    Recorded { session: DemonstrationSessionRecord },
    Refused { reason: String },
}

/// The SQLite adapter for the E10 Skill aggregates.
#[derive(Clone)]
pub struct SqliteSkillStore {
    store: SqliteWorkspaceStore,
    context: SkillEventContext,
}

impl SqliteSkillStore {
    pub fn new(
        store: SqliteWorkspaceStore,
        mut context: SkillEventContext,
    ) -> Result<Self, StoreError> {
        if [
            &context.event_id,
            &context.origin_runtime_id,
            &context.hlc_timestamp,
            &context.correlation_id,
        ]
        .iter()
        .any(|value| value.trim().is_empty())
        {
            return Err(StoreError::Invalid(
                "Skill event context is incomplete".to_owned(),
            ));
        }
        context.recorded_at = canonicalize_utc_timestamp(&context.recorded_at).map_err(|_| {
            StoreError::Invalid("Skill event context timestamp is invalid".to_owned())
        })?;
        Ok(Self { store, context })
    }
    /// The recorded instant the current context commits with.
    pub fn recorded_at(&self) -> String {
        self.context.recorded_at.clone()
    }
    /// A read-only handle for projections that never commit an event.
    ///
    /// The placeholder context is never written: read paths use neither the event
    /// identity nor the recorded timestamp.
    pub fn read_only(store: SqliteWorkspaceStore) -> Self {
        Self {
            store,
            context: SkillEventContext {
                event_id: "read-only".to_owned(),
                origin_runtime_id: "read-only".to_owned(),
                hlc_timestamp: "1970-01-01T00:00:00Z".to_owned(),
                correlation_id: "read-only".to_owned(),
                causation_id: None,
                recorded_at: "1970-01-01T00:00:00Z".to_owned(),
            },
        }
    }
    fn run<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let (reply, receive) = mpsc::channel();
        self.store
            .execute_command(
                Command::Operation {
                    operation: Box::new(move |connection| {
                        let _ = reply.send(Ok(operation(connection)));
                    }),
                },
                receive,
            )
            .map_err(|_| StoreError::ExecutorStopped)?
    }
    /// Commit one Skill revision.
    pub fn put_skill(&self, request: SkillMutationRequest) -> Result<CommittedSkill, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let (skill, prior_version) = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedSkill>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                let current = load_aggregate::<SkillRecord>(
                    &tx,
                    &store,
                    &request.workspace_id,
                    SKILL_ENTITY,
                    &request.skill.skill_id,
                )?;
                let next_version = match (&current, request.expected_version) {
                    (None, None) => 1,
                    (None, Some(_)) => {
                        return Err(StoreError::Conflict {
                            expected: None,
                            actual: None,
                        });
                    }
                    (Some(existing), Some(expected)) if existing.version == expected => {
                        existing.version + 1
                    }
                    (Some(existing), _) => {
                        return Err(StoreError::Conflict {
                            expected: request.expected_version,
                            actual: Some(existing.version),
                        });
                    }
                };
                let mut skill = request.skill.clone();
                skill.workspace_id = request.workspace_id.clone();
                skill.version = next_version;
                skill.validate().map_err(|error| {
                    StoreError::Invalid(format!(
                        "Skill record is invalid: {}",
                        error.reason_code()
                    ))
                })?;
                // One capability identity may name exactly one Skill in a Workspace.
                // A second Skill that claims the same identity is a duplicate, not a
                // revision, and is rejected before anything is persisted.
                let identity_taken: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?1 AND entity_type='skill' AND json_extract(payload_json,'$.capability_id')=?2 AND entity_id<>?3)",
                        params![
                            request.workspace_id,
                            skill.capability_ref.capability_id,
                            skill.skill_id
                        ],
                        |row| row.get(0),
                    )
                    .map_err(map_database_error)?;
                if identity_taken {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let prior_version = current.as_ref().map(|existing| existing.version);
                tx.commit().map_err(map_database_error)?;
                (skill, prior_version)
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                skill.version,
                &skill,
                SKILL_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedSkill>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                SKILL_ENTITY,
                &skill.skill_id,
                prior_version,
            )?;
            let identity_taken: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM domain_events WHERE workspace_id=?1 AND entity_type='skill' AND json_extract(payload_json,'$.capability_id')=?2 AND entity_id<>?3)",
                    params![
                        request.workspace_id,
                        skill.capability_ref.capability_id,
                        skill.skill_id
                    ],
                    |row| row.get(0),
                )
                .map_err(map_database_error)?;
            if identity_taken {
                return Err(StoreError::Conflict {
                    expected: None,
                    actual: None,
                });
            }
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                SKILL_ENTITY,
                &skill.skill_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event_draft = event_draft(
                &context,
                &request.workspace_id,
                SKILL_ENTITY,
                &skill.skill_id,
                skill.version,
                "skill.revised.v1",
                json!({
                    "skill_id": skill.skill_id,
                    "workspace_id": request.workspace_id,
                    "kind": skill.kind,
                    "status": skill.status,
                    "capability_id": skill.capability_ref.capability_id,
                    "manifest_digest": skill.current_revision_record().map(|revision| revision.manifest_digest.clone()),
                    "current_revision": skill.current_revision,
                    "aggregate_version": skill.version,
                }),
            )?;
            let event = insert_domain_event(&tx, &event_draft, &state_ref)?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "SKILL_REVISION_COMMITTED",
                &json!({"skill_id": skill.skill_id}),
                &context,
                &json!({"skill_id": skill.skill_id, "version": skill.version}),
            )?;
            let committed = CommittedSkill {
                skill,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Read one Skill.
    pub fn get_skill(
        &self,
        principal_id: &str,
        workspace_id: &str,
        skill_id: &str,
    ) -> Result<Option<SkillRecord>, StoreError> {
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        let id = skill_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            load_aggregate::<SkillRecord>(&tx, &store, &workspace, SKILL_ENTITY, &id)
        })
    }
    /// List the bounded Skills of one Workspace.
    pub fn list_skills(
        &self,
        principal_id: &str,
        workspace_id: &str,
        after: Option<(String, String)>,
        limit: usize,
    ) -> Result<SkillPage, StoreError> {
        if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
            return Err(StoreError::Invalid(
                "Skill page limit is invalid".to_owned(),
            ));
        }
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            let page =
                list_aggregate::<SkillRecord>(&tx, &store, &workspace, SKILL_ENTITY, after, limit)?;
            Ok(SkillPage {
                items: page.items,
                next: page.next,
            })
        })
    }
    /// List the bounded Skills of one Workspace that match a predicate.
    ///
    /// The predicate runs while the page is built, so a filtered page neither
    /// skips a matching Skill nor returns one twice.
    pub fn list_skills_matching<F>(
        &self,
        principal_id: &str,
        workspace_id: &str,
        after: Option<(String, String)>,
        limit: usize,
        keep: F,
    ) -> Result<SkillPage, StoreError>
    where
        F: Fn(&SkillRecord) -> bool + Send + 'static,
    {
        if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
            return Err(StoreError::Invalid(
                "Skill page limit is invalid".to_owned(),
            ));
        }
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            let page = list_aggregate_filtered::<SkillRecord, F>(
                &tx,
                &store,
                &workspace,
                SKILL_ENTITY,
                after,
                limit,
                keep,
            )?;
            Ok(SkillPage {
                items: page.items,
                next: page.next,
            })
        })
    }
    /// Create one SkillProposal.
    pub fn create_skill_proposal(
        &self,
        request: SkillProposalCreateRequest,
    ) -> Result<CommittedSkillProposal, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let proposal = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedSkillProposal>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                if current_aggregate_revision(
                    &tx,
                    &request.workspace_id,
                    SKILL_PROPOSAL_ENTITY,
                    &request.proposal.proposal_id,
                )?
                .is_some()
                {
                    return Err(StoreError::Conflict {
                        expected: None,
                        actual: None,
                    });
                }
                let mut proposal = request.proposal.clone();
                proposal.workspace_id = request.workspace_id.clone();
                proposal.version = 1;
                proposal.validate().map_err(|error| {
                    StoreError::Invalid(format!(
                        "SkillProposal record is invalid: {}",
                        error.reason_code()
                    ))
                })?;
                verify_proposal_references(&tx, &request.workspace_id, &proposal)?;
                tx.commit().map_err(map_database_error)?;
                proposal
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                1,
                &proposal,
                SKILL_PROPOSAL_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedSkillProposal>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                SKILL_PROPOSAL_ENTITY,
                &proposal.proposal_id,
                None,
            )?;
            verify_proposal_references(&tx, &request.workspace_id, &proposal)?;
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                SKILL_PROPOSAL_ENTITY,
                &proposal.proposal_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &request.workspace_id,
                    SKILL_PROPOSAL_ENTITY,
                    &proposal.proposal_id,
                    1,
                    "skill.proposal.created.v1",
                    json!({
                        "proposal_id": proposal.proposal_id,
                        "workspace_id": request.workspace_id,
                        "source": proposal.source,
                        "status": proposal.status,
                        "redaction_status": proposal.redaction.status,
                        "draft_digest": proposal.draft_digest,
                        "aggregate_version": 1,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "SKILL_PROPOSAL_CREATED",
                &json!({"proposal_id": proposal.proposal_id}),
                &context,
                &json!({"proposal_id": proposal.proposal_id, "status": proposal.status}),
            )?;
            let committed = CommittedSkillProposal {
                proposal,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
    /// Read one SkillProposal.
    pub fn get_skill_proposal(
        &self,
        principal_id: &str,
        workspace_id: &str,
        proposal_id: &str,
    ) -> Result<Option<SkillProposalRecord>, StoreError> {
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        let id = proposal_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            load_aggregate::<SkillProposalRecord>(
                &tx,
                &store,
                &workspace,
                SKILL_PROPOSAL_ENTITY,
                &id,
            )
        })
    }
    /// List the bounded SkillProposals of one Workspace.
    ///
    /// The status filter is applied while paging, so a filtered page never
    /// skips a matching proposal and never repeats one across pages.
    pub fn list_skill_proposals(
        &self,
        principal_id: &str,
        workspace_id: &str,
        status: Option<SkillProposalStatus>,
        after: Option<(String, String)>,
        limit: usize,
    ) -> Result<SkillProposalPage, StoreError> {
        if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
            return Err(StoreError::Invalid(
                "SkillProposal page limit is invalid".to_owned(),
            ));
        }
        let store = self.store.clone();
        let workspace = workspace_id.to_owned();
        let principal = principal_id.to_owned();
        self.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &workspace, &principal)?;
            let page = match status {
                Some(status) => list_aggregate_filtered::<SkillProposalRecord, _>(
                    &tx,
                    &store,
                    &workspace,
                    SKILL_PROPOSAL_ENTITY,
                    after,
                    limit,
                    move |proposal| proposal.status == status,
                )?,
                None => list_aggregate::<SkillProposalRecord>(
                    &tx,
                    &store,
                    &workspace,
                    SKILL_PROPOSAL_ENTITY,
                    after,
                    limit,
                )?,
            };
            Ok(SkillProposalPage {
                items: page.items,
                next: page.next,
            })
        })
    }
    /// Record one owner decision on a SkillProposal.
    pub fn review_skill_proposal(
        &self,
        request: SkillProposalReviewRequest,
    ) -> Result<CommittedSkillProposal, StoreError> {
        let context = self.context.clone();
        let store = self.store.clone();
        self.run(move |connection| {
            let request_digest = digest(canonical_json(&request.request_payload)?.as_slice());
            // Probe under Immediate, put aggregate state outside the lock, then CAS-commit.
            let (proposal, outcome) = {
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_database_error)?;
                authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
                if let Some(replay) = find_receipt::<CommittedSkillProposal>(
                    &tx,
                    &request.principal_id,
                    &request.request_id,
                    &request_digest,
                )? {
                    tx.commit().map_err(map_database_error)?;
                    return Ok(replay);
                }
                let current = load_aggregate::<SkillProposalRecord>(
                    &tx,
                    &store,
                    &request.workspace_id,
                    SKILL_PROPOSAL_ENTITY,
                    &request.proposal_id,
                )?
                .ok_or(StoreError::NotFound)?;
                if current.version != request.expected_version {
                    return Err(StoreError::Conflict {
                        expected: Some(request.expected_version),
                        actual: Some(current.version),
                    });
                }
                let outcome = evaluate_skill_proposal_review(
                    &current,
                    &request.principal_id,
                    &request.reviewer,
                    request.decision,
                    &context.recorded_at,
                )
                .map_err(skill_guard_error)?;
                let mut proposal = current.clone();
                proposal.status = outcome.status;
                proposal.approved_by = match request.decision {
                    SkillProposalDecision::Approve => Some(request.principal_id.clone()),
                    SkillProposalDecision::Reject => None,
                };
                proposal.updated_at = context.recorded_at.clone();
                proposal.version = current.version + 1;
                tx.commit().map_err(map_database_error)?;
                (proposal, outcome)
            };
            let state_ref = put_skill_aggregate_state(
                &store,
                &request.workspace_id,
                proposal.version,
                &proposal,
                SKILL_PROPOSAL_MEDIA_TYPE,
            )?;
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_database_error)?;
            authorize_owner(&tx, &request.workspace_id, &request.principal_id)?;
            if let Some(replay) = find_receipt::<CommittedSkillProposal>(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
            )? {
                tx.commit().map_err(map_database_error)?;
                return Ok(replay);
            }
            require_aggregate_revision(
                &tx,
                &request.workspace_id,
                SKILL_PROPOSAL_ENTITY,
                &proposal.proposal_id,
                Some(request.expected_version),
            )?;
            insert_skill_aggregate_snapshot(
                &tx,
                &request.workspace_id,
                SKILL_PROPOSAL_ENTITY,
                &proposal.proposal_id,
                &state_ref,
                &context.recorded_at,
            )?;
            let event = insert_domain_event(
                &tx,
                &event_draft(
                    &context,
                    &request.workspace_id,
                    SKILL_PROPOSAL_ENTITY,
                    &proposal.proposal_id,
                    proposal.version,
                    "skill.proposal.reviewed.v1",
                    json!({
                        "proposal_id": proposal.proposal_id,
                        "workspace_id": request.workspace_id,
                        "status": proposal.status,
                        "decision": request.decision,
                        "reviewed_by": outcome.reviewed_by,
                        "publication_blocker": outcome.publication_blocker,
                        "activated_skill_id": outcome.activated_skill_id,
                        "aggregate_version": proposal.version,
                    }),
                )?,
                &state_ref,
            )?;
            write_audit(
                &tx,
                &request.workspace_id,
                &request.principal_id,
                "SKILL_PROPOSAL_REVIEWED",
                &json!({"proposal_id": proposal.proposal_id}),
                &context,
                &json!({
                    "proposal_id": proposal.proposal_id,
                    "status": proposal.status,
                    "publication_blocker": outcome.publication_blocker,
                }),
            )?;
            let committed = CommittedSkillProposal {
                proposal,
                event,
                replayed: false,
            };
            let response = encode(&committed)?;
            write_receipt(
                &tx,
                &request.principal_id,
                &request.request_id,
                &request_digest,
                &response,
                &context.recorded_at,
            )?;
            tx.commit().map_err(map_database_error)?;
            Ok(committed)
        })
    }
}
include!("skill_parts/part02.rs");

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

include!("skill_parts/part01.rs");
