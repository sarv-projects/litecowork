//! AgentSessionSupervisor and AgentTurnCoordinator for Conversation turns.
//!
//! Orchestrates the three-phase session lifecycle:
//! 1. Reservation: STARTING AgentSession committed in SQLite.
//! 2. Native Handshake: Spawn or connect to native agent adapter (OpenCode, Claude Code, etc.)
//!    outside SQLite.
//! 3. Activation: Atomic SQLite CAS `activate_conversation_agent_session` binding native handle and
//!    transitioning turn OPEN -> RUNNING.
//! 4. Prompt Dispatch: Canonical conversation context package materialized and sent to native agent.
//! 5. Response Streaming & Terminal Settlement: Stream deltas collected and atomically committed
//!    via `commit_conversation_agent_response`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use storage_core::conversation::{
    CommitConversationAgentResponse, ConversationDispatchIntent, ConversationDispatchState,
    ConversationMessageRecord, ConversationSessionEnd, ConversationTurn, ConversationTurnStatus,
    ConversationTurnStore, ConversationTurnUsage, SettleConversationSession,
    SettleConversationTurn, TurnCommand, UsageAttributionSource,
};
use storage_core::{
    ActivateConversationAgentSession, ActivateTaskPlanningSession, AgentCatalogStore,
    AgentHostInstanceRecord, AgentHostStore, AgentSessionRecord, AgentSessionStore,
    ConversationAgentSessionStart, EventDraft, MarkStartingAgentSessionLost,
    MarkStartingConversationAgentSessionLost, SettleTaskPlanningSession, StoreError,
    TaskPlanningSessionStart, TaskStore, WorkspaceCreateRequest,
};
use storage_sqlite::{SqliteConversationStore, SqliteWorkspaceStore};

use super::adapter::{
    AgentAdapter, CancelSignal, ObserverSet, OpenCodeAdapter, StreamBudget, TurnFailure,
    TurnObservation, TurnObserver, UsageCollector,
};
use super::host_supervisor::{
    DynHostSupervisor, HostStartError, RetainedNativeHost, start_host_process,
};
use super::native_provider::NativeProviderKey;
use super::normalizer::NormalizedAgentEvent;
use super::opencode_server::{
    OpenCodeEnvironment, OpenCodeError, OpenCodePermissionDecision, OpenCodeServer,
    OpenCodeServerConfig, OpenCodeServerProtocol,
};

const MAX_NATIVE_PERMISSION_PROMPTS_PER_TURN: usize = 32;
const MAX_NATIVE_PERMISSION_PROMPTS_PER_RUNTIME: usize = 256;
const MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION: usize = 8;
const MAX_NATIVE_PERMISSION_IDEMPOTENCY_KEYS_PER_PROMPT: usize = 16;
const MAX_NATIVE_PERMISSION_SEQUENCE_PER_TURN: u32 = 4_096;

/// The active turn worker is the only owner of the native server. Keep the
/// permission operations behind this narrow boundary so worker dispatch and
/// reconciliation can be exercised without launching an external process.
trait NativePermissionProvider {
    fn reply_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        decision: OpenCodePermissionDecision,
    ) -> Result<(), OpenCodeError>;

    fn list_session_permissions(
        &mut self,
        session_id: &str,
    ) -> Result<serde_json::Value, OpenCodeError>;
}

impl NativePermissionProvider for OpenCodeServer {
    fn reply_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        decision: OpenCodePermissionDecision,
    ) -> Result<(), OpenCodeError> {
        OpenCodeServer::reply_session_permission(self, session_id, request_id, decision)
    }

    fn list_session_permissions(
        &mut self,
        session_id: &str,
    ) -> Result<serde_json::Value, OpenCodeError> {
        OpenCodeServer::list_session_permissions(self, session_id)
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct NativePermissionScope {
    workspace_id: String,
    conversation_id: String,
    turn_id: String,
    retry_ordinal: u32,
    agent_session_id: String,
    runtime_incarnation_id: String,
    native_session_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum NativePermissionState {
    Pending,
    Replying,
    Answered,
    OutcomeUnknown,
    SessionEnded,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum NativePermissionDecision {
    AllowOnce,
    RejectSessionPending,
}

impl NativePermissionDecision {
    fn public_name(self) -> &'static str {
        match self {
            Self::AllowOnce => "ALLOW_ONCE",
            Self::RejectSessionPending => "REJECT_SESSION_PENDING",
        }
    }

    fn provider_decision(self) -> OpenCodePermissionDecision {
        match self {
            Self::AllowOnce => OpenCodePermissionDecision::Once,
            Self::RejectSessionPending => OpenCodePermissionDecision::Reject,
        }
    }
}

pub(crate) struct NativePermissionCommand {
    prompt_token: String,
    decision: NativePermissionDecision,
    completed: tokio::sync::oneshot::Sender<()>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct NativePermissionPromptView {
    sequence: u32,
    prompt_token: String,
    state: NativePermissionState,
    action: String,
    explanation: Option<String>,
    resource_count: usize,
    resources: Vec<String>,
    decision: Option<String>,
}

impl NativePermissionPromptView {
    pub(crate) fn sequence(&self) -> u32 {
        self.sequence
    }

    pub(crate) fn prompt_token(&self) -> &str {
        &self.prompt_token
    }

    pub(crate) fn state_name(&self) -> &'static str {
        match self.state {
            NativePermissionState::Pending => "PENDING",
            NativePermissionState::Replying => "REPLYING",
            NativePermissionState::Answered => "ANSWERED",
            NativePermissionState::OutcomeUnknown => "OUTCOME_UNKNOWN",
            NativePermissionState::SessionEnded => "SESSION_ENDED",
        }
    }

    pub(crate) fn decision(&self) -> Option<&str> {
        self.decision.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativePermissionAttemptSnapshot {
    pub(crate) sequence: u32,
    pub(crate) items: Vec<NativePermissionPromptView>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativePermissionWorkspaceItemView {
    pub(crate) conversation_id: String,
    pub(crate) turn_id: String,
    pub(crate) retry_ordinal: u32,
    pub(crate) sequence: u32,
    pub(crate) agent_session_id: String,
    pub(crate) runtime_incarnation_id: String,
    pub(crate) prompt: NativePermissionPromptView,
}

#[derive(Clone, Debug)]
struct NativePermissionPrompt {
    scope: NativePermissionScope,
    native_request_id: String,
    native_resources: Vec<String>,
    view: NativePermissionPromptView,
    idempotency: Vec<(String, String, NativePermissionDecision)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NativePermissionRegistryError {
    ForeignSession,
    InvalidPrompt,
    ConflictingDuplicate,
    Capacity,
    TokenCollision,
    StalePrompt,
    ReplyConflict,
    ReplyCapacity,
    MailboxUnavailable,
    Poisoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativePermissionReplyError {
    SessionEnded,
    Conflict,
    Unavailable,
}

impl From<NativePermissionRegistryError> for NativePermissionReplyError {
    fn from(error: NativePermissionRegistryError) -> Self {
        match error {
            NativePermissionRegistryError::StalePrompt
            | NativePermissionRegistryError::MailboxUnavailable => Self::SessionEnded,
            NativePermissionRegistryError::ReplyConflict => Self::Conflict,
            _ => Self::Unavailable,
        }
    }
}

/// Ephemeral, process-local permission correlation. Native provider identifiers
/// exist only in this registry and never in its serializable prompt projection.
#[derive(Clone, Default)]
struct NativePermissionRegistry {
    prompts: Arc<Mutex<HashMap<String, NativePermissionPrompt>>>,
    mailboxes: Arc<Mutex<HashMap<NativePermissionScope, SyncSender<NativePermissionCommand>>>>,
}

impl NativePermissionRegistry {
    fn register(
        &self,
        scope: &NativePermissionScope,
        event: &NormalizedAgentEvent,
        workspace_root: Option<&Path>,
    ) -> Result<NativePermissionPromptView, NativePermissionRegistryError> {
        let NormalizedAgentEvent::PermissionAsked {
            permission_id,
            native_session_id,
            action,
            resources,
            message,
        } = event
        else {
            return Err(NativePermissionRegistryError::InvalidPrompt);
        };
        for _ in 0..3 {
            let mut token_bytes = [0_u8; 32];
            getrandom::fill(&mut token_bytes)
                .map_err(|_| NativePermissionRegistryError::InvalidPrompt)?;
            let token = hex::encode(token_bytes);
            match self.register_with_token_and_display(
                scope,
                native_session_id,
                token,
                permission_id.clone(),
                action.clone(),
                message.clone(),
                resources.clone(),
                permission_resource_labels(workspace_root, resources),
            ) {
                Err(NativePermissionRegistryError::TokenCollision) => continue,
                result => return result,
            }
        }
        Err(NativePermissionRegistryError::TokenCollision)
    }

    fn register_with_token(
        &self,
        scope: &NativePermissionScope,
        observed_session_id: &str,
        token: String,
        native_request_id: String,
        action: String,
        explanation: Option<String>,
        native_resources: Vec<String>,
    ) -> Result<NativePermissionPromptView, NativePermissionRegistryError> {
        let display_resources = permission_resource_labels(None, &native_resources);
        self.register_with_token_and_display(
            scope,
            observed_session_id,
            token,
            native_request_id,
            action,
            explanation,
            native_resources,
            display_resources,
        )
    }


    /// Register one polled OpenCode v2 `Permission.Request` item. The v2
    /// server does not emit a `permission.asked` SSE envelope, so the drive
    /// loop polls the pending list and registers new native requests here.
    /// Re-polling an already-registered request returns its existing view.
    fn register_polled(
        &self,
        scope: &NativePermissionScope,
        workspace_root: Option<&Path>,
        item: &serde_json::Value,
    ) -> Result<NativePermissionPromptView, NativePermissionRegistryError> {
        let session_id = item
            .get("sessionID")
            .and_then(serde_json::Value::as_str)
            .ok_or(NativePermissionRegistryError::InvalidPrompt)?;
        let request_id = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .ok_or(NativePermissionRegistryError::InvalidPrompt)?;
        let action = item
            .get("action")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("permission");
        let explanation = item.get("message").and_then(serde_json::Value::as_str);
        let mut resources = Vec::new();
        if let Some(values) = item.get("resources").and_then(serde_json::Value::as_array) {
            for value in values {
                let resource = value
                    .as_str()
                    .ok_or(NativePermissionRegistryError::InvalidPrompt)?;
                resources.push(resource.to_owned());
            }
        }
        for _ in 0..3 {
            let mut token_bytes = [0_u8; 32];
            getrandom::fill(&mut token_bytes)
                .map_err(|_| NativePermissionRegistryError::InvalidPrompt)?;
            let token = hex::encode(token_bytes);
            match self.register_with_token_and_display(
                scope,
                session_id,
                token,
                request_id.to_owned(),
                action.to_owned(),
                explanation.map(str::to_owned),
                resources.clone(),
                permission_resource_labels(workspace_root, &resources),
            ) {
                Err(NativePermissionRegistryError::TokenCollision) => continue,
                result => return result,
            }
        }
        Err(NativePermissionRegistryError::TokenCollision)
    }

    /// Native request ids already registered for one scope (poll dedupe).
    fn registered_native_ids(&self, scope: &NativePermissionScope) -> HashSet<String> {
        self.prompts
            .lock()
            .map(|prompts| {
                prompts
                    .values()
                    .filter(|prompt| prompt.scope == *scope)
                    .map(|prompt| prompt.native_request_id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
    #[allow(clippy::too_many_arguments)]
    fn register_with_token_and_display(
        &self,
        scope: &NativePermissionScope,
        observed_session_id: &str,
        token: String,
        native_request_id: String,
        action: String,
        explanation: Option<String>,
        native_resources: Vec<String>,
        display_resources: Vec<String>,
    ) -> Result<NativePermissionPromptView, NativePermissionRegistryError> {
        if observed_session_id != scope.native_session_id {
            return Err(NativePermissionRegistryError::ForeignSession);
        }
        if !(32..=128).contains(&token.len())
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || native_request_id.is_empty()
            || native_request_id.len() > 128
            || native_request_id.chars().any(char::is_control)
            || native_resources.len() > 64
            || display_resources.len() != native_resources.len().min(16)
            || display_resources.iter().any(|resource| {
                resource.is_empty()
                    || resource.len() > 128
                    || resource.chars().any(char::is_control)
            })
        {
            return Err(NativePermissionRegistryError::InvalidPrompt);
        }
        let action = permission_display_text(&action, 128)
            .filter(|value| !value.is_empty())
            .ok_or(NativePermissionRegistryError::InvalidPrompt)?;
        let explanation = explanation
            .as_deref()
            .and_then(|value| permission_display_text(value, 512));
        let mut prompts = self
            .prompts
            .lock()
            .map_err(|_| NativePermissionRegistryError::Poisoned)?;

        if let Some(existing) = prompts
            .values()
            .find(|prompt| prompt.scope == *scope && prompt.native_request_id == native_request_id)
        {
            if existing.view.action == action
                && existing.view.explanation == explanation
                && existing.native_resources == native_resources
            {
                return Ok(existing.view.clone());
            }
            return Err(NativePermissionRegistryError::ConflictingDuplicate);
        }

        if prompts.contains_key(&token) {
            return Err(NativePermissionRegistryError::TokenCollision);
        }
        if prompts.len() >= MAX_NATIVE_PERMISSION_PROMPTS_PER_RUNTIME
            || prompts
                .values()
                .filter(|prompt| prompt.scope == *scope)
                .count()
                >= MAX_NATIVE_PERMISSION_PROMPTS_PER_TURN
        {
            return Err(NativePermissionRegistryError::Capacity);
        }

        let sequence = next_permission_sequence(&prompts, scope)?;
        let view = NativePermissionPromptView {
            sequence,
            prompt_token: token.clone(),
            state: NativePermissionState::Pending,
            action,
            explanation,
            resource_count: native_resources.len(),
            resources: display_resources,
            decision: None,
        };
        prompts.insert(
            token,
            NativePermissionPrompt {
                scope: scope.clone(),
                native_request_id,
                native_resources,
                view: view.clone(),
                idempotency: Vec::new(),
            },
        );
        Ok(view)
    }

    fn register_mailbox(
        &self,
        scope: NativePermissionScope,
        sender: SyncSender<NativePermissionCommand>,
        bus: crate::transient_frames::TransientFrameBus,
    ) -> Result<NativePermissionMailboxRegistration, NativePermissionRegistryError> {
        let mut mailboxes = self
            .mailboxes
            .lock()
            .map_err(|_| NativePermissionRegistryError::Poisoned)?;
        if mailboxes.contains_key(&scope) {
            return Err(NativePermissionRegistryError::MailboxUnavailable);
        }
        mailboxes.insert(scope.clone(), sender);
        Ok(NativePermissionMailboxRegistration {
            registry: self.clone(),
            scope,
            bus,
        })
    }

    fn begin_reply(
        &self,
        scope: &NativePermissionScope,
        token: &str,
        principal_id: &str,
        idempotency_key: &str,
        decision: NativePermissionDecision,
    ) -> Result<NativePermissionReplyStart, NativePermissionRegistryError> {
        let mut prompts = self
            .prompts
            .lock()
            .map_err(|_| NativePermissionRegistryError::Poisoned)?;
        for (other_token, other) in &*prompts {
            if let Some((_, _, previous_decision)) = other
                .idempotency
                .iter()
                .find(|(principal, key, _)| principal == principal_id && key == idempotency_key)
            {
                if other_token == token && other.scope == *scope && *previous_decision == decision {
                    return Ok(NativePermissionReplyStart::Replay(other.view.clone()));
                }
                return Err(NativePermissionRegistryError::ReplyConflict);
            }
        }
        if prompts.values().any(|other| {
            other.scope == *scope
                && other.scope.native_session_id == scope.native_session_id
                && other.view.state == NativePermissionState::Replying
        }) {
            // One provider reply at a time preserves session-wide rejection semantics.
            return Err(NativePermissionRegistryError::ReplyConflict);
        }
        let sequence = next_permission_sequence(&prompts, scope)?;
        let prompt = prompts
            .get_mut(token)
            .filter(|prompt| prompt.scope == *scope)
            .ok_or(NativePermissionRegistryError::StalePrompt)?;

        if prompt.view.state != NativePermissionState::Pending {
            return Err(match prompt.view.state {
                NativePermissionState::SessionEnded => NativePermissionRegistryError::StalePrompt,
                _ => NativePermissionRegistryError::ReplyConflict,
            });
        }
        if prompt.idempotency.len() >= MAX_NATIVE_PERMISSION_IDEMPOTENCY_KEYS_PER_PROMPT {
            return Err(NativePermissionRegistryError::ReplyCapacity);
        }
        let sender = self
            .mailboxes
            .lock()
            .map_err(|_| NativePermissionRegistryError::Poisoned)?
            .get(scope)
            .cloned()
            .ok_or(NativePermissionRegistryError::MailboxUnavailable)?;

        prompt.view.state = NativePermissionState::Replying;
        prompt.view.decision = Some(decision.public_name().to_owned());
        prompt.view.sequence = sequence;
        prompt.idempotency.push((
            principal_id.to_owned(),
            idempotency_key.to_owned(),
            decision,
        ));
        Ok(NativePermissionReplyStart::Dispatch(sender))
    }

    fn rollback_unaccepted_reply(
        &self,
        scope: &NativePermissionScope,
        token: &str,
        principal_id: &str,
        idempotency_key: &str,
    ) {
        let Ok(mut prompts) = self.prompts.lock() else {
            return;
        };
        let sequence = next_permission_sequence(&prompts, scope).ok();
        if let Some(prompt) = prompts
            .get_mut(token)
            .filter(|prompt| prompt.scope == *scope)
            && prompt.view.state == NativePermissionState::Replying
        {
            prompt.view.state = NativePermissionState::Pending;
            prompt.view.decision = None;
            if let Some(sequence) = sequence {
                prompt.view.sequence = sequence;
            }
            prompt
                .idempotency
                .retain(|(principal, key, _)| principal != principal_id || key != idempotency_key);
        }
    }

    fn view_for_scope(
        &self,
        scope: &NativePermissionScope,
        token: &str,
    ) -> Option<NativePermissionPromptView> {
        self.prompts
            .lock()
            .ok()?
            .get(token)
            .filter(|prompt| prompt.scope == *scope)
            .map(|prompt| prompt.view.clone())
    }

    fn service_queued_commands(
        &self,
        server: &mut impl NativePermissionProvider,
        scope: &NativePermissionScope,
        receiver: &Receiver<NativePermissionCommand>,
        bus: &crate::transient_frames::TransientFrameBus,
    ) {
        for _ in 0..MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION {
            let command = match receiver.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            };
            self.apply_reply_command(server, scope, command, bus);
        }
    }

    fn apply_reply_command(
        &self,
        server: &mut impl NativePermissionProvider,
        scope: &NativePermissionScope,
        command: NativePermissionCommand,
        bus: &crate::transient_frames::TransientFrameBus,
    ) {
        let target = self.prompts.lock().ok().and_then(|prompts| {
            prompts.get(&command.prompt_token).and_then(|prompt| {
                (prompt.scope == *scope
                    && prompt.view.state == NativePermissionState::Replying
                    && prompt.view.decision.as_deref() == Some(command.decision.public_name()))
                .then(|| {
                    (
                        prompt.scope.native_session_id.clone(),
                        prompt.native_request_id.clone(),
                    )
                })
            })
        });
        let Some((native_session_id, native_request_id)) = target else {
            let _ = command.completed.send(());
            return;
        };

        let changed = if server
            .reply_session_permission(
                &native_session_id,
                &native_request_id,
                command.decision.provider_decision(),
            )
            .is_ok()
        {
            self.acknowledge_reply(scope, &command.prompt_token, command.decision)
        } else {
            // An error can mean the provider applied the reply but the acknowledgment
            // was lost. Read only the exact session's pending list; never replay POST.
            let pending_ids = server
                .list_session_permissions(&native_session_id)
                .ok()
                .and_then(|value| pending_permission_ids(&value, &native_session_id));
            self.reconcile_reply(scope, &command.prompt_token, command.decision, pending_ids)
        };
        for prompt in changed {
            publish_native_permission_prompt(bus, scope, &prompt);
        }
        let _ = command.completed.send(());
    }

    fn acknowledge_reply(
        &self,
        scope: &NativePermissionScope,
        token: &str,
        decision: NativePermissionDecision,
    ) -> Vec<NativePermissionPromptView> {
        let Ok(mut prompts) = self.prompts.lock() else {
            return Vec::new();
        };
        let mut tokens = prompts
            .iter()
            .filter_map(|(prompt_token, prompt)| {
                let affected = prompt.scope == *scope
                    && (prompt_token == token
                        || (decision == NativePermissionDecision::RejectSessionPending
                            && prompt.view.state == NativePermissionState::Pending));
                (affected
                    && matches!(
                        prompt.view.state,
                        NativePermissionState::Pending | NativePermissionState::Replying
                    ))
                .then(|| prompt_token.clone())
            })
            .collect::<Vec<_>>();
        tokens.sort();
        let mut changed = Vec::with_capacity(tokens.len());
        for prompt_token in tokens {
            let Ok(sequence) = next_permission_sequence(&prompts, scope) else {
                break;
            };
            if let Some(prompt) = prompts.get_mut(&prompt_token) {
                prompt.view.state = NativePermissionState::Answered;
                prompt.view.decision = Some(decision.public_name().to_owned());
                prompt.view.sequence = sequence;
                changed.push(prompt.view.clone());
            }
        }
        changed
    }

    fn reconcile_reply(
        &self,
        scope: &NativePermissionScope,
        token: &str,
        decision: NativePermissionDecision,
        pending_ids: Option<HashSet<String>>,
    ) -> Vec<NativePermissionPromptView> {
        let Ok(mut prompts) = self.prompts.lock() else {
            return Vec::new();
        };
        let mut tokens = prompts
            .iter()
            .filter_map(|(prompt_token, prompt)| {
                let affected = prompt.scope == *scope
                    && (prompt_token == token
                        || (decision == NativePermissionDecision::RejectSessionPending
                            && prompt.view.state == NativePermissionState::Pending));
                affected.then(|| prompt_token.clone())
            })
            .collect::<Vec<_>>();
        tokens.sort();
        let mut changed = Vec::with_capacity(tokens.len());
        for prompt_token in tokens {
            let Ok(sequence) = next_permission_sequence(&prompts, scope) else {
                break;
            };
            let Some(prompt) = prompts.get_mut(&prompt_token) else {
                continue;
            };
            let still_pending = pending_ids
                .as_ref()
                .is_some_and(|ids| ids.contains(&prompt.native_request_id));
            if still_pending {
                prompt.view.state = NativePermissionState::Pending;
                prompt.view.decision = None;
            } else {
                prompt.view.state = NativePermissionState::OutcomeUnknown;
                prompt.view.decision = Some(decision.public_name().to_owned());
            }
            prompt.view.sequence = sequence;
            changed.push(prompt.view.clone());
        }
        changed
    }

    fn scope_for_token(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        retry_ordinal: u32,
        agent_session_id: &str,
        runtime_incarnation_id: &str,
        token: &str,
    ) -> Result<NativePermissionScope, NativePermissionRegistryError> {
        let prompts = self
            .prompts
            .lock()
            .map_err(|_| NativePermissionRegistryError::Poisoned)?;
        let prompt = prompts
            .get(token)
            .filter(|prompt| {
                prompt.scope.workspace_id == workspace_id
                    && prompt.scope.conversation_id == conversation_id
                    && prompt.scope.turn_id == turn_id
                    && prompt.scope.retry_ordinal == retry_ordinal
                    && prompt.scope.agent_session_id == agent_session_id
                    && prompt.scope.runtime_incarnation_id == runtime_incarnation_id
            })
            .ok_or(NativePermissionRegistryError::StalePrompt)?;
        Ok(prompt.scope.clone())
    }

    fn snapshot(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        retry_ordinal: u32,
        agent_session_id: &str,
        runtime_incarnation_id: &str,
    ) -> NativePermissionAttemptSnapshot {
        let Ok(prompts) = self.prompts.lock() else {
            return NativePermissionAttemptSnapshot {
                sequence: 0,
                items: Vec::new(),
            };
        };
        let mut result = prompts
            .values()
            .filter(|prompt| {
                prompt.scope.workspace_id == workspace_id
                    && prompt.scope.conversation_id == conversation_id
                    && prompt.scope.turn_id == turn_id
                    && prompt.scope.retry_ordinal == retry_ordinal
                    && prompt.scope.agent_session_id == agent_session_id
                    && prompt.scope.runtime_incarnation_id == runtime_incarnation_id
            })
            .map(|prompt| prompt.view.clone())
            .collect::<Vec<_>>();
        result.sort_by(|left, right| left.sequence.cmp(&right.sequence));
        let sequence = result
            .iter()
            .map(|prompt| prompt.sequence)
            .max()
            .unwrap_or(0);
        NativePermissionAttemptSnapshot {
            sequence,
            items: result,
        }
    }

    fn workspace_snapshot(&self, workspace_id: &str) -> Vec<NativePermissionWorkspaceItemView> {
        let Ok(prompts) = self.prompts.lock() else {
            return Vec::new();
        };
        let mut result = prompts
            .values()
            .filter(|prompt| {
                prompt.scope.workspace_id == workspace_id
                    && matches!(
                        prompt.view.state,
                        NativePermissionState::Pending
                            | NativePermissionState::Replying
                            | NativePermissionState::OutcomeUnknown
                    )
            })
            .map(|prompt| NativePermissionWorkspaceItemView {
                conversation_id: prompt.scope.conversation_id.clone(),
                turn_id: prompt.scope.turn_id.clone(),
                retry_ordinal: prompt.scope.retry_ordinal,
                sequence: prompts
                    .values()
                    .filter(|candidate| candidate.scope == prompt.scope)
                    .map(|candidate| candidate.view.sequence)
                    .max()
                    .unwrap_or(0),
                agent_session_id: prompt.scope.agent_session_id.clone(),
                runtime_incarnation_id: prompt.scope.runtime_incarnation_id.clone(),
                prompt: prompt.view.clone(),
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            left.prompt
                .sequence
                .cmp(&right.prompt.sequence)
                .then_with(|| left.prompt.prompt_token.cmp(&right.prompt.prompt_token))
        });
        result
    }

    fn end_attempt(&self, scope: &NativePermissionScope) -> Vec<NativePermissionPromptView> {
        let Ok(mut prompts) = self.prompts.lock() else {
            return Vec::new();
        };
        let mut tokens = prompts
            .iter()
            .filter_map(|(token, prompt)| {
                (prompt.scope == *scope
                    && matches!(
                        prompt.view.state,
                        NativePermissionState::Pending
                            | NativePermissionState::Replying
                            | NativePermissionState::OutcomeUnknown
                    ))
                .then(|| token.clone())
            })
            .collect::<Vec<_>>();
        tokens.sort();
        let mut changed = Vec::with_capacity(tokens.len());
        for token in tokens {
            let Ok(sequence) = next_permission_sequence(&prompts, scope) else {
                break;
            };
            if let Some(prompt) = prompts.get_mut(&token) {
                prompt.view.state = NativePermissionState::SessionEnded;
                prompt.view.sequence = sequence;
                changed.push(prompt.view.clone());
            }
        }
        changed
    }

    fn discard_scope(&self, scope: &NativePermissionScope) {
        let Ok(mut prompts) = self.prompts.lock() else {
            return;
        };
        prompts.retain(|_, prompt| prompt.scope != *scope);
    }
}

fn next_permission_sequence(
    prompts: &HashMap<String, NativePermissionPrompt>,
    scope: &NativePermissionScope,
) -> Result<u32, NativePermissionRegistryError> {
    let last = prompts
        .values()
        .filter(|prompt| prompt.scope == *scope)
        .map(|prompt| prompt.view.sequence)
        .max()
        .unwrap_or(0);
    last.checked_add(1)
        .filter(|sequence| *sequence <= MAX_NATIVE_PERMISSION_SEQUENCE_PER_TURN)
        .ok_or(NativePermissionRegistryError::Capacity)
}

fn pending_permission_ids(
    value: &serde_json::Value,
    expected_session_id: &str,
) -> Option<HashSet<String>> {
    let items = value.get("data")?.as_array()?;
    if items.len() > MAX_NATIVE_PERMISSION_PROMPTS_PER_RUNTIME {
        return None;
    }
    let mut pending = HashSet::with_capacity(items.len());
    for item in items {
        let request_id = item.get("id")?.as_str()?;
        let session_id = item.get("sessionID")?.as_str()?;
        if request_id.is_empty()
            || request_id.len() > 128
            || request_id.chars().any(char::is_control)
            || session_id != expected_session_id
            || !pending.insert(request_id.to_owned())
        {
            return None;
        }
    }
    Some(pending)
}

enum NativePermissionReplyStart {
    Replay(NativePermissionPromptView),
    Dispatch(SyncSender<NativePermissionCommand>),
}

struct NativePermissionMailboxRegistration {
    registry: NativePermissionRegistry,
    scope: NativePermissionScope,
    bus: crate::transient_frames::TransientFrameBus,
}

impl Drop for NativePermissionMailboxRegistration {
    fn drop(&mut self) {
        for prompt in self.registry.end_attempt(&self.scope) {
            publish_native_permission_prompt(&self.bus, &self.scope, &prompt);
        }
        // Permission correlation is usable only while this exact native attempt is
        // alive. Retaining terminal rows would exhaust the Runtime cap across
        // sequential turns and leave stale tokens resident after session close.
        self.registry.discard_scope(&self.scope);
        if let Ok(mut mailboxes) = self.registry.mailboxes.lock() {
            mailboxes.remove(&self.scope);
        }
    }
}

struct NativePermissionObserver {
    registry: NativePermissionRegistry,
    scope: NativePermissionScope,
    bus: crate::transient_frames::TransientFrameBus,
    workspace_root: Option<PathBuf>,
}

impl NativePermissionObserver {
    fn new(
        registry: NativePermissionRegistry,
        scope: NativePermissionScope,
        bus: crate::transient_frames::TransientFrameBus,
        workspace_root: Option<PathBuf>,
    ) -> Self {
        Self {
            registry,
            scope,
            bus,
            workspace_root,
        }
    }
}

fn publish_native_permission_prompt(
    bus: &crate::transient_frames::TransientFrameBus,
    scope: &NativePermissionScope,
    prompt: &NativePermissionPromptView,
) {
    let frame = json!({
        "type": "turn.permission",
        "workspace_id": scope.workspace_id,
        "conversation_id": scope.conversation_id,
        "turn_id": scope.turn_id,
        "retry_ordinal": scope.retry_ordinal,
        "sequence": prompt.sequence,
        "prompt_token": prompt.prompt_token,
        "state": prompt.state_name(),
        "action": prompt.action,
        "explanation": prompt.explanation,
        "resource_count": prompt.resource_count,
        "resources": prompt.resources,
        "decision": prompt.decision,
    });
    if let Ok(bytes) = serde_json::to_vec(&frame) {
        bus.publish(crate::transient_frames::TransientFrame {
            workspace_id: scope.workspace_id.clone(),
            conversation_id: scope.conversation_id.clone(),
            bytes,
        });
    }
}

impl TurnObserver for NativePermissionObserver {
    fn on_event(&mut self, event: &NormalizedAgentEvent) {
        let Ok(prompt) = self
            .registry
            .register(&self.scope, event, self.workspace_root.as_deref())
        else {
            return;
        };
        publish_native_permission_prompt(&self.bus, &self.scope, &prompt);
    }

    fn finish(&mut self) {}
}

fn permission_display_text(raw: &str, max_bytes: usize) -> Option<String> {
    let mut cleaned = String::new();
    for character in raw.chars().filter(|character| !character.is_control()) {
        if cleaned.len() + character.len_utf8() > max_bytes {
            break;
        }
        cleaned.push(character);
    }
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Show a native resource path only after proving it is an existing, non-link
/// path beneath the already-resolved Workspace root. The provider's path itself
/// remains private for exact pending-list reconciliation.
fn permission_resource_labels(workspace_root: Option<&Path>, resources: &[String]) -> Vec<String> {
    let canonical_root = workspace_root.and_then(|root| std::fs::canonicalize(root).ok());
    resources
        .iter()
        .take(16)
        .enumerate()
        .map(|(index, resource)| {
            let fallback = format!("Resource {}", index + 1);
            let Some(root) = canonical_root.as_deref() else {
                return fallback;
            };
            permission_resource_label(root, resource, index + 1).unwrap_or(fallback)
        })
        .collect()
}

fn permission_path_without_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(value) = path.to_str() {
            let unc_prefix = "\\\\?\\UNC\\";
            if value
                .get(..unc_prefix.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(unc_prefix))
            {
                return PathBuf::from(format!("\\\\{}", &value[unc_prefix.len()..]));
            }
            if let Some(value) = value.strip_prefix("\\\\?\\") {
                return PathBuf::from(value);
            }
        }
    }
    path.to_path_buf()
}

include!("supervisor_parts/part01.rs");
include!("supervisor_parts/part02.rs");
include!("supervisor_parts/part03.rs");
include!("supervisor_parts/part04.rs");
