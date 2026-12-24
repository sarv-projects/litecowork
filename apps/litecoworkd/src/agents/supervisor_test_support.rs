use super::*;
use std::thread::JoinHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProviderReply {
    pub(crate) session_id: String,
    pub(crate) request_id: String,
    pub(crate) decision: &'static str,
}

struct RecordingProvider {
    replies: Arc<Mutex<Vec<ProviderReply>>>,
    reply_started: Option<SyncSender<()>>,
    release_reply: Option<Receiver<()>>,
}

impl NativePermissionProvider for RecordingProvider {
    fn reply_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        decision: OpenCodePermissionDecision,
    ) -> Result<(), OpenCodeError> {
        let decision = match decision {
            OpenCodePermissionDecision::Once => "once",
            OpenCodePermissionDecision::Reject => "reject",
        };
        self.replies
            .lock()
            .map_err(|_| OpenCodeError::InvalidResponse)?
            .push(ProviderReply {
                session_id: session_id.to_owned(),
                request_id: request_id.to_owned(),
                decision,
            });
        if let Some(reply_started) = &self.reply_started {
            let _ = reply_started.send(());
        }
        if let Some(release_reply) = &self.release_reply {
            let _ = release_reply.recv();
        }
        Ok(())
    }

    fn list_session_permissions(
        &mut self,
        _session_id: &str,
    ) -> Result<serde_json::Value, OpenCodeError> {
        Ok(json!({ "data": [] }))
    }
}

pub(crate) struct PermissionWorker {
    mailbox: Option<NativePermissionMailboxRegistration>,
    worker: Option<JoinHandle<()>>,
    replies: Arc<Mutex<Vec<ProviderReply>>>,
    reply_started: Option<Receiver<()>>,
    release_reply: Option<SyncSender<()>>,
}

impl PermissionWorker {
    pub(crate) async fn wait_for_provider_reply(&self) {
        let reply_started = self
            .reply_started
            .as_ref()
            .expect("blocked test worker has a reply-start notification");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match reply_started.try_recv() {
                    Ok(()) => return,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        panic!("fake provider worker ended before the reply call")
                    }
                }
            }
        })
        .await
        .expect("worker reaches the fake provider reply boundary");
    }

    pub(crate) fn close_mailbox(&mut self) {
        drop(self.mailbox.take());
    }

    pub(crate) fn release_provider_reply(&mut self) {
        if let Some(release_reply) = self.release_reply.take() {
            let _ = release_reply.send(());
        }
    }

    pub(crate) fn finish(mut self) -> Vec<ProviderReply> {
        self.close_mailbox();
        self.release_provider_reply();
        self.worker
            .take()
            .expect("test permission worker thread exists")
            .join()
            .expect("test permission worker exits after mailbox closes");
        self.replies
            .lock()
            .expect("test provider reply log remains available")
            .clone()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_permission_worker(
    supervisor: &AgentSessionSupervisor,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    retry_ordinal: u32,
    agent_session_id: &str,
    runtime_incarnation_id: &str,
    native_session_id: &str,
    prompt_token: &str,
    native_request_id: &str,
) -> PermissionWorker {
    start_permission_worker_internal(
        supervisor,
        workspace_id,
        conversation_id,
        turn_id,
        retry_ordinal,
        agent_session_id,
        runtime_incarnation_id,
        native_session_id,
        prompt_token,
        native_request_id,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_blocked_permission_worker(
    supervisor: &AgentSessionSupervisor,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    retry_ordinal: u32,
    agent_session_id: &str,
    runtime_incarnation_id: &str,
    native_session_id: &str,
    prompt_token: &str,
    native_request_id: &str,
) -> PermissionWorker {
    start_permission_worker_internal(
        supervisor,
        workspace_id,
        conversation_id,
        turn_id,
        retry_ordinal,
        agent_session_id,
        runtime_incarnation_id,
        native_session_id,
        prompt_token,
        native_request_id,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn start_permission_worker_internal(
    supervisor: &AgentSessionSupervisor,
    workspace_id: &str,
    conversation_id: &str,
    turn_id: &str,
    retry_ordinal: u32,
    agent_session_id: &str,
    runtime_incarnation_id: &str,
    native_session_id: &str,
    prompt_token: &str,
    native_request_id: &str,
    block_reply: bool,
) -> PermissionWorker {
    let scope = NativePermissionScope {
        workspace_id: workspace_id.to_owned(),
        conversation_id: conversation_id.to_owned(),
        turn_id: turn_id.to_owned(),
        retry_ordinal,
        agent_session_id: agent_session_id.to_owned(),
        runtime_incarnation_id: runtime_incarnation_id.to_owned(),
        native_session_id: native_session_id.to_owned(),
    };
    let registry = supervisor.native_permissions.clone();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let mailbox = registry
        .register_mailbox(scope.clone(), sender, bus.clone())
        .expect("test permission mailbox registers");
    registry
        .register_with_token(
            &scope,
            native_session_id,
            prompt_token.to_owned(),
            native_request_id.to_owned(),
            "writeFile".to_owned(),
            Some("Update the selected file".to_owned()),
            Vec::new(),
        )
        .expect("test permission prompt registers in the Runtime registry");

    let replies = Arc::new(Mutex::new(Vec::new()));
    let provider_replies = Arc::clone(&replies);
    let worker_registry = registry.clone();
    let worker_scope = scope.clone();
    let (reply_started, provider_reply_started) = if block_reply {
        let (sender, receiver) = sync_channel(1);
        (Some(receiver), Some(sender))
    } else {
        (None, None)
    };
    let (release_reply, provider_release_reply) = if block_reply {
        let (sender, receiver) = sync_channel(1);
        (Some(sender), Some(receiver))
    } else {
        (None, None)
    };
    let worker = std::thread::spawn(move || {
        let mut provider = RecordingProvider {
            replies: provider_replies,
            reply_started: provider_reply_started,
            release_reply: provider_release_reply,
        };
        while let Ok(command) = receiver.recv() {
            worker_registry.apply_reply_command(&mut provider, &worker_scope, command, &bus);
        }
    });

    PermissionWorker {
        mailbox: Some(mailbox),
        worker: Some(worker),
        replies,
        reply_started,
        release_reply,
    }
}
