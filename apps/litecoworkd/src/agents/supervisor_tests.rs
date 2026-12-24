use super::*;

struct FakeNativePermissionProvider {
    replies: Vec<(String, String, OpenCodePermissionDecision)>,
    reply_result: Result<(), OpenCodeError>,
    pending: serde_json::Value,
    pending_sessions: Vec<String>,
}

impl NativePermissionProvider for FakeNativePermissionProvider {
    fn reply_session_permission(
        &mut self,
        session_id: &str,
        request_id: &str,
        decision: OpenCodePermissionDecision,
    ) -> Result<(), super::super::opencode_server::OpenCodeError> {
        self.replies
            .push((session_id.to_owned(), request_id.to_owned(), decision));
        self.reply_result
    }

    fn list_session_permissions(
        &mut self,
        session_id: &str,
    ) -> Result<serde_json::Value, super::super::opencode_server::OpenCodeError> {
        self.pending_sessions.push(session_id.to_owned());
        Ok(self.pending.clone())
    }
}

#[test]
fn native_permission_worker_dispatches_exact_private_identifiers_once_and_publishes_ack() {
    let registry = NativePermissionRegistry::default();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let mut frames = bus.subscribe();
    let scope = NativePermissionScope {
        workspace_id: "ws-worker".to_owned(),
        conversation_id: "conv-worker".to_owned(),
        turn_id: "turn-worker".to_owned(),
        retry_ordinal: 3,
        agent_session_id: "agent-session-worker".to_owned(),
        runtime_incarnation_id: "inc-worker".to_owned(),
        native_session_id: "native-session-private".to_owned(),
    };
    let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _mailbox = registry
        .register_mailbox(scope.clone(), sender, bus.clone())
        .expect("active attempt mailbox is registered");
    let token = "a".repeat(64);
    registry
        .register_with_token(
            &scope,
            &scope.native_session_id,
            token.clone(),
            "native-request-private".to_owned(),
            "writeFile".to_owned(),
            Some("Update the selected file".to_owned()),
            vec!["C:/private/workspace/file.txt".to_owned()],
        )
        .expect("provider request is registered");

    let NativePermissionReplyStart::Dispatch(reply_sender) = registry
        .begin_reply(
            &scope,
            &token,
            "owner-worker",
            "permission-reply-key",
            NativePermissionDecision::AllowOnce,
        )
        .expect("reply is admitted once")
    else {
        panic!("first decision must dispatch to the active worker");
    };
    let (completed, response) = tokio::sync::oneshot::channel();
    reply_sender
        .try_send(NativePermissionCommand {
            prompt_token: token.clone(),
            decision: NativePermissionDecision::AllowOnce,
            completed,
        })
        .expect("reply command fits the bounded mailbox");

    let mut provider = FakeNativePermissionProvider {
        replies: Vec::new(),
        reply_result: Ok(()),
        pending: json!({ "data": [] }),
        pending_sessions: Vec::new(),
    };
    registry.service_queued_commands(&mut provider, &scope, &receiver, &bus);
    response
        .blocking_recv()
        .expect("worker acknowledges local command completion");

    assert_eq!(
        provider.replies,
        [(
            "native-session-private".to_owned(),
            "native-request-private".to_owned(),
            OpenCodePermissionDecision::Once,
        )],
        "the worker must reply once to the exact private provider scope and request"
    );
    let settled = registry
        .view_for_scope(&scope, &token)
        .expect("selected prompt remains in active attempt scope");
    assert_eq!(settled.state_name(), "ANSWERED");
    assert_eq!(settled.decision(), Some("ALLOW_ONCE"));

    let frame = frames
        .try_recv()
        .expect("worker publishes the acknowledgment");
    let frame_json: serde_json::Value =
        serde_json::from_slice(&frame.bytes).expect("permission frame is valid JSON");
    assert_eq!(frame_json["state"], "ANSWERED");
    assert_eq!(frame_json["decision"], "ALLOW_ONCE");
    let serialized = frame_json.to_string();
    assert!(!serialized.contains("native-session-private"));
    assert!(!serialized.contains("native-request-private"));
    assert!(!serialized.contains("C:/private/workspace/file.txt"));
}

#[test]
fn native_permission_worker_rejects_same_session_pending_requests_once() {
    let registry = NativePermissionRegistry::default();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let scope = NativePermissionScope {
        workspace_id: "ws-reject-worker".to_owned(),
        conversation_id: "conv-reject-worker".to_owned(),
        turn_id: "turn-reject-worker".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-reject-worker".to_owned(),
        runtime_incarnation_id: "inc-reject-worker".to_owned(),
        native_session_id: "native-session-reject-private".to_owned(),
    };
    let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _mailbox = registry
        .register_mailbox(scope.clone(), sender, bus.clone())
        .expect("active attempt mailbox is registered");
    let selected = "a".repeat(64);
    let other = "b".repeat(64);
    for (token, request_id) in [
        (&selected, "native-request-selected"),
        (&other, "native-request-other-pending"),
    ] {
        registry
            .register_with_token(
                &scope,
                &scope.native_session_id,
                token.clone(),
                request_id.to_owned(),
                "writeFile".to_owned(),
                None,
                vec![],
            )
            .expect("provider request is registered");
    }

    let NativePermissionReplyStart::Dispatch(reply_sender) = registry
        .begin_reply(
            &scope,
            &selected,
            "owner-reject-worker",
            "reject-reply-key",
            NativePermissionDecision::RejectSessionPending,
        )
        .expect("session rejection is admitted once")
    else {
        panic!("first decision must dispatch to the active worker");
    };
    let (completed, response) = tokio::sync::oneshot::channel();
    reply_sender
        .try_send(NativePermissionCommand {
            prompt_token: selected.clone(),
            decision: NativePermissionDecision::RejectSessionPending,
            completed,
        })
        .expect("reply command fits the bounded mailbox");

    let mut provider = FakeNativePermissionProvider {
        replies: Vec::new(),
        reply_result: Ok(()),
        pending: json!({ "data": [] }),
        pending_sessions: Vec::new(),
    };
    registry.service_queued_commands(&mut provider, &scope, &receiver, &bus);
    response
        .blocking_recv()
        .expect("worker acknowledges local command completion");

    assert_eq!(
        provider.replies,
        [(
            "native-session-reject-private".to_owned(),
            "native-request-selected".to_owned(),
            OpenCodePermissionDecision::Reject,
        )],
        "the provider receives one rejection for the selected native request"
    );
    assert!(provider.pending_sessions.is_empty());
    for token in [&selected, &other] {
        let settled = registry
            .view_for_scope(&scope, token)
            .expect("same-session prompt remains in active scope");
        assert_eq!(settled.state_name(), "ANSWERED");
        assert_eq!(settled.decision(), Some("REJECT_SESSION_PENDING"));
    }
}

#[test]
fn native_permission_worker_reconciles_ambiguous_reply_once_without_replay() {
    let registry = NativePermissionRegistry::default();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let scope = NativePermissionScope {
        workspace_id: "ws-ambiguous-worker".to_owned(),
        conversation_id: "conv-ambiguous-worker".to_owned(),
        turn_id: "turn-ambiguous-worker".to_owned(),
        retry_ordinal: 1,
        agent_session_id: "agent-session-ambiguous-worker".to_owned(),
        runtime_incarnation_id: "inc-ambiguous-worker".to_owned(),
        native_session_id: "native-session-ambiguous-private".to_owned(),
    };
    let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _mailbox = registry
        .register_mailbox(scope.clone(), sender, bus.clone())
        .expect("active attempt mailbox is registered");
    let token = "c".repeat(64);
    registry
        .register_with_token(
            &scope,
            &scope.native_session_id,
            token.clone(),
            "native-request-still-pending".to_owned(),
            "writeFile".to_owned(),
            None,
            vec![],
        )
        .expect("provider request is registered");
    let NativePermissionReplyStart::Dispatch(reply_sender) = registry
        .begin_reply(
            &scope,
            &token,
            "owner-ambiguous-worker",
            "ambiguous-reply-key",
            NativePermissionDecision::AllowOnce,
        )
        .expect("reply is admitted once")
    else {
        panic!("first decision must dispatch to the active worker");
    };
    let (completed, response) = tokio::sync::oneshot::channel();
    reply_sender
        .try_send(NativePermissionCommand {
            prompt_token: token.clone(),
            decision: NativePermissionDecision::AllowOnce,
            completed,
        })
        .expect("reply command fits the bounded mailbox");

    let mut provider = FakeNativePermissionProvider {
        replies: Vec::new(),
        reply_result: Err(OpenCodeError::Timeout),
        pending: json!({
            "data": [{
                "id": "native-request-still-pending",
                "sessionID": "native-session-ambiguous-private"
            }]
        }),
        pending_sessions: Vec::new(),
    };
    registry.service_queued_commands(&mut provider, &scope, &receiver, &bus);
    response
        .blocking_recv()
        .expect("worker acknowledges local command completion");

    assert_eq!(
        provider.replies.len(),
        1,
        "the uncertain reply is never replayed"
    );
    assert_eq!(
        provider.pending_sessions,
        ["native-session-ambiguous-private"]
    );
    let still_pending = registry
        .view_for_scope(&scope, &token)
        .expect("prompt remains in active attempt scope");
    assert_eq!(still_pending.state_name(), "PENDING");
    assert_eq!(still_pending.decision(), None);
}

#[test]
fn native_permission_registry_projects_opaque_scoped_prompt_without_native_identifiers() {
    let registry = NativePermissionRegistry::default();
    let token = "a".repeat(64);
    let scope = NativePermissionScope {
        workspace_id: "ws-one".to_owned(),
        conversation_id: "conv-one".to_owned(),
        turn_id: "turn-one".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-one".to_owned(),
        runtime_incarnation_id: "inc-one".to_owned(),
        native_session_id: "native-session-secret".to_owned(),
    };
    let prompt = registry
        .register_with_token(
            &scope,
            &scope.native_session_id,
            token.clone(),
            "native-request-secret".to_owned(),
            "writeFile".to_owned(),
            Some("Update the selected file".to_owned()),
            vec!["C:/private/workspace/secret.txt".to_owned()],
        )
        .expect("register normalized native permission");

    let serialized = serde_json::to_string(&prompt).expect("serialize public prompt");
    assert!(serialized.contains(&token));
    assert!(serialized.contains("writeFile"));
    assert_eq!(prompt.resource_count, 1);
    assert_eq!(prompt.resources, ["Resource 1"]);
    assert!(!serialized.contains("native-session-secret"));
    assert!(!serialized.contains("native-request-secret"));
    assert!(!serialized.contains("C:/private/workspace/secret.txt"));

    assert_eq!(
        registry.register_with_token(
            &scope,
            &scope.native_session_id,
            "b".repeat(64),
            "native-request-secret".to_owned(),
            "writeFile".to_owned(),
            Some("Update the selected file".to_owned()),
            vec!["C:/private/workspace/secret.txt".to_owned()],
        ),
        Ok(prompt.clone()),
        "an identical provider notification is idempotent"
    );
    assert_eq!(
        registry.register_with_token(
            &scope,
            &scope.native_session_id,
            "c".repeat(64),
            "native-request-secret".to_owned(),
            "deleteFile".to_owned(),
            Some("Update the selected file".to_owned()),
            vec!["C:/private/workspace/secret.txt".to_owned()],
        ),
        Err(NativePermissionRegistryError::ConflictingDuplicate)
    );

    let wrong_turn = NativePermissionScope {
        turn_id: "turn-other".to_owned(),
        ..scope.clone()
    };
    assert!(
        registry
            .snapshot(
                &wrong_turn.workspace_id,
                &wrong_turn.conversation_id,
                &wrong_turn.turn_id,
                wrong_turn.retry_ordinal,
                &wrong_turn.agent_session_id,
                &wrong_turn.runtime_incarnation_id,
            )
            .items
            .is_empty()
    );
    let active_snapshot = registry.snapshot(
        &scope.workspace_id,
        &scope.conversation_id,
        &scope.turn_id,
        scope.retry_ordinal,
        &scope.agent_session_id,
        &scope.runtime_incarnation_id,
    );
    assert_eq!(active_snapshot.sequence, 1);
    assert_eq!(active_snapshot.items, [prompt]);
    let ended = registry.end_attempt(&scope);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].sequence(), 2);
    assert_eq!(
        registry
            .snapshot(
                &scope.workspace_id,
                &scope.conversation_id,
                &scope.turn_id,
                scope.retry_ordinal,
                &scope.agent_session_id,
                &scope.runtime_incarnation_id,
            )
            .items[0]
            .state,
        NativePermissionState::SessionEnded
    );
}

#[test]
fn native_permission_resource_projection_shows_only_existing_workspace_relative_paths() {
    let workspace = tempfile::tempdir().expect("temporary workspace");
    let source = workspace.path().join("src");
    std::fs::create_dir_all(&source).expect("create workspace subdirectory");
    std::fs::write(source.join("main.rs"), "fn main() {}").expect("create workspace file");
    let outside = tempfile::tempdir().expect("temporary outside directory");
    let external_file = outside.path().join("secret.txt");
    std::fs::write(&external_file, "secret").expect("create external file");
    let canonical_root = std::fs::canonicalize(workspace.path()).expect("canonical root");

    let labels = permission_resource_labels(
        Some(&canonical_root),
        &[
            "src/main.rs".to_owned(),
            external_file.to_string_lossy().into_owned(),
            "../outside.txt".to_owned(),
            "missing.txt".to_owned(),
        ],
    );

    assert_eq!(
        labels,
        [
            "src/main.rs",
            "External resource 2",
            "Resource 3",
            "Resource 4"
        ]
    );
    assert!(
        labels
            .iter()
            .all(|label| !label.contains(workspace.path().to_string_lossy().as_ref()))
    );
    assert!(
        labels
            .iter()
            .all(|label| !label.contains(outside.path().to_string_lossy().as_ref()))
    );
}

#[cfg(unix)]
#[test]
fn native_permission_resource_projection_does_not_follow_workspace_symlinks() {
    use std::os::unix::fs::symlink;

    let workspace = tempfile::tempdir().expect("temporary workspace");
    let outside = tempfile::tempdir().expect("temporary outside directory");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "secret").expect("create external file");
    symlink(&secret, workspace.path().join("secret-link")).expect("create workspace symlink");
    let canonical_root = std::fs::canonicalize(workspace.path()).expect("canonical root");

    assert_eq!(
        permission_resource_labels(Some(&canonical_root), &["secret-link".to_owned()]),
        ["Resource 1"],
        "a symlink target must not disclose a path outside the Workspace"
    );
}

#[test]
fn native_permission_attempt_end_closes_unknown_outcome_without_claiming_a_reply() {
    let registry = NativePermissionRegistry::default();
    let scope = NativePermissionScope {
        workspace_id: "ws-unknown-end".to_owned(),
        conversation_id: "conv-unknown-end".to_owned(),
        turn_id: "turn-unknown-end".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-unknown-end".to_owned(),
        runtime_incarnation_id: "inc-unknown-end".to_owned(),
        native_session_id: "native-session-unknown-end".to_owned(),
    };
    let (sender, _receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _mailbox = registry
        .register_mailbox(
            scope.clone(),
            sender,
            crate::transient_frames::TransientFrameBus::for_tests(),
        )
        .expect("active attempt mailbox is registered");
    let token = "d".repeat(64);
    registry
        .register_with_token(
            &scope,
            &scope.native_session_id,
            token.clone(),
            "native-request-unknown-end".to_owned(),
            "writeFile".to_owned(),
            None,
            Vec::new(),
        )
        .expect("register prompt");
    registry
        .begin_reply(
            &scope,
            &token,
            "owner-unknown-end",
            "reply-key-unknown-end",
            NativePermissionDecision::AllowOnce,
        )
        .expect("start one decision");
    let uncertain =
        registry.reconcile_reply(&scope, &token, NativePermissionDecision::AllowOnce, None);
    assert_eq!(uncertain[0].state, NativePermissionState::OutcomeUnknown);
    assert_eq!(uncertain[0].decision(), Some("ALLOW_ONCE"));

    let ended = registry.end_attempt(&scope);

    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].state, NativePermissionState::SessionEnded);
    assert_eq!(ended[0].decision(), Some("ALLOW_ONCE"));
    assert_eq!(ended[0].sequence(), 4);
}

#[test]
fn native_permission_registry_reclaims_prompt_capacity_when_attempt_ends() {
    let registry = NativePermissionRegistry::default();
    let mut registrations = Vec::new();
    let mut receivers = Vec::new();
    let mut next_prompt = 0_usize;

    for attempt in 0..8 {
        let scope = NativePermissionScope {
            workspace_id: "ws-capacity".to_owned(),
            conversation_id: format!("conv-{attempt}"),
            turn_id: format!("turn-{attempt}"),
            retry_ordinal: 0,
            agent_session_id: format!("agent-session-{attempt}"),
            runtime_incarnation_id: "inc-capacity".to_owned(),
            native_session_id: format!("native-session-{attempt}"),
        };
        let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
        registrations.push(
            registry
                .register_mailbox(
                    scope.clone(),
                    sender,
                    crate::transient_frames::TransientFrameBus::for_tests(),
                )
                .expect("active attempt mailbox is registered"),
        );
        receivers.push(receiver);

        for _ in 0..MAX_NATIVE_PERMISSION_PROMPTS_PER_TURN {
            registry
                .register_with_token(
                    &scope,
                    &scope.native_session_id,
                    format!("{next_prompt:064x}"),
                    format!("permission-{next_prompt}"),
                    "writeFile".to_owned(),
                    None,
                    vec![],
                )
                .expect("active prompts fit the Runtime bound");
            next_prompt += 1;
        }
    }

    let overflow_scope = NativePermissionScope {
        workspace_id: "ws-capacity".to_owned(),
        conversation_id: "conv-overflow".to_owned(),
        turn_id: "turn-overflow".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-overflow".to_owned(),
        runtime_incarnation_id: "inc-capacity".to_owned(),
        native_session_id: "native-session-overflow".to_owned(),
    };
    assert_eq!(
        registry.register_with_token(
            &overflow_scope,
            &overflow_scope.native_session_id,
            "f".repeat(64),
            "permission-overflow".to_owned(),
            "writeFile".to_owned(),
            None,
            vec![],
        ),
        Err(NativePermissionRegistryError::Capacity),
        "the Runtime bound remains effective while all retained attempts are active"
    );

    drop(registrations.remove(0));
    let (sender, receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _registration = registry
        .register_mailbox(
            overflow_scope.clone(),
            sender,
            crate::transient_frames::TransientFrameBus::for_tests(),
        )
        .expect("a new attempt can register after the ended attempt is released");
    receivers.push(receiver);
    assert!(
        registry
            .register_with_token(
                &overflow_scope,
                &overflow_scope.native_session_id,
                "f".repeat(64),
                "permission-after-release".to_owned(),
                "writeFile".to_owned(),
                None,
                vec![],
            )
            .is_ok()
    );
}

#[test]
fn native_permission_reply_fences_replay_and_reconciles_session_rejection() {
    let registry = NativePermissionRegistry::default();
    let scope = NativePermissionScope {
        workspace_id: "ws-reply".to_owned(),
        conversation_id: "conv-reply".to_owned(),
        turn_id: "turn-reply".to_owned(),
        retry_ordinal: 1,
        agent_session_id: "agent-session-reply".to_owned(),
        runtime_incarnation_id: "inc-reply".to_owned(),
        native_session_id: "native-session-reply".to_owned(),
    };
    let (sender, _receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let _mailbox = registry
        .register_mailbox(
            scope.clone(),
            sender,
            crate::transient_frames::TransientFrameBus::for_tests(),
        )
        .expect("attempt mailbox is registered");
    let register = |token: &str, request_id: &str| {
        registry
            .register_with_token(
                &scope,
                &scope.native_session_id,
                token.to_owned(),
                request_id.to_owned(),
                "writeFile".to_owned(),
                None,
                vec![],
            )
            .expect("prompt is registered")
    };
    let selected = "a".repeat(64);
    let second = "b".repeat(64);
    let third = "c".repeat(64);
    assert_eq!(register(&selected, "permission-selected").sequence(), 1);
    assert_eq!(register(&second, "permission-second").sequence(), 2);
    assert_eq!(register(&third, "permission-third").sequence(), 3);

    assert!(matches!(
        registry.begin_reply(
            &scope,
            &selected,
            "owner-a",
            "permission-key-1",
            NativePermissionDecision::AllowOnce,
        ),
        Ok(NativePermissionReplyStart::Dispatch(_))
    ));
    let replay = registry
        .begin_reply(
            &scope,
            &selected,
            "owner-a",
            "permission-key-1",
            NativePermissionDecision::AllowOnce,
        )
        .expect("identical idempotency replay returns current state");
    assert!(matches!(
        replay,
        NativePermissionReplyStart::Replay(NativePermissionPromptView {
            sequence: 4,
            state: NativePermissionState::Replying,
            ..
        })
    ));
    assert!(matches!(
        registry.begin_reply(
            &scope,
            &selected,
            "owner-a",
            "permission-key-1",
            NativePermissionDecision::RejectSessionPending,
        ),
        Err(NativePermissionRegistryError::ReplyConflict)
    ));
    assert!(
        matches!(
            registry.begin_reply(
                &scope,
                &second,
                "owner-a",
                "permission-key-1",
                NativePermissionDecision::AllowOnce,
            ),
            Err(NativePermissionRegistryError::ReplyConflict)
        ),
        "one principal cannot reuse a reply key for another prompt"
    );
    let acknowledged =
        registry.acknowledge_reply(&scope, &selected, NativePermissionDecision::AllowOnce);
    assert_eq!(acknowledged.len(), 1);
    assert_eq!(acknowledged[0].sequence(), 5);

    assert!(matches!(
        registry.begin_reply(
            &scope,
            &second,
            "owner-b",
            "permission-key-1",
            NativePermissionDecision::RejectSessionPending,
        ),
        Ok(NativePermissionReplyStart::Dispatch(_))
    ));
    let mut pending = HashSet::new();
    pending.insert("permission-third".to_owned());
    registry.reconcile_reply(
        &scope,
        &second,
        NativePermissionDecision::RejectSessionPending,
        Some(pending),
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &second)
            .expect("selected prompt")
            .state,
        NativePermissionState::OutcomeUnknown
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &second)
            .expect("unknown prompt")
            .sequence(),
        7
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &third)
            .expect("other pending prompt")
            .state,
        NativePermissionState::Pending,
        "a pending-list result keeps other still-pending session prompts actionable"
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &third)
            .expect("pending prompt")
            .sequence(),
        8
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &second)
            .expect("selected prompt")
            .decision(),
        Some("REJECT_SESSION_PENDING"),
        "an unresolved outcome retains the attempted decision for honest display"
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &third)
            .expect("other pending prompt")
            .decision(),
        None,
        "a confirmed still-pending prompt does not retain a stale attempted decision"
    );

    assert!(matches!(
        registry.begin_reply(
            &scope,
            &third,
            "owner-b",
            "permission-key-2",
            NativePermissionDecision::RejectSessionPending,
        ),
        Ok(NativePermissionReplyStart::Dispatch(_))
    ));
    registry.reconcile_reply(
        &scope,
        &third,
        NativePermissionDecision::RejectSessionPending,
        None,
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &third)
            .expect("third prompt")
            .state,
        NativePermissionState::OutcomeUnknown,
        "an unreadable pending list disables every possibly affected rejection"
    );
    assert_eq!(
        registry
            .view_for_scope(&scope, &third)
            .expect("unknown prompt")
            .sequence(),
        10
    );
}

#[test]
fn native_permission_registry_rejects_foreign_session_and_conflicting_duplicate() {
    let registry = NativePermissionRegistry::default();
    let scope = NativePermissionScope {
        workspace_id: "ws-one".to_owned(),
        conversation_id: "conv-one".to_owned(),
        turn_id: "turn-one".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-one".to_owned(),
        runtime_incarnation_id: "inc-one".to_owned(),
        native_session_id: "native-session-one".to_owned(),
    };
    assert_eq!(
        registry.register_with_token(
            &scope,
            "foreign-native-session",
            "opaque-prompt-token-000000000000000000000001".to_owned(),
            "native-request-one".to_owned(),
            "readFile".to_owned(),
            None,
            vec![],
        ),
        Err(NativePermissionRegistryError::ForeignSession)
    );
    let event = NormalizedAgentEvent::PermissionAsked {
        permission_id: "native-request-one".to_owned(),
        native_session_id: scope.native_session_id.clone(),
        action: "readFile".to_owned(),
        resources: vec!["/private/path".to_owned()],
        message: None,
    };
    let registered = registry
        .register(&scope, &event, None)
        .expect("generate an opaque prompt token");
    assert_eq!(registered.prompt_token.len(), 64);
    assert!(
        registered
            .prompt_token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
}

#[test]
fn native_permission_observer_publishes_only_scoped_sanitized_frame() {
    let registry = NativePermissionRegistry::default();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let mut receiver = bus.subscribe();
    let scope = NativePermissionScope {
        workspace_id: "ws-one".to_owned(),
        conversation_id: "conv-one".to_owned(),
        turn_id: "turn-one".to_owned(),
        retry_ordinal: 2,
        agent_session_id: "agent-session-one".to_owned(),
        runtime_incarnation_id: "inc-one".to_owned(),
        native_session_id: "native-session-secret".to_owned(),
    };
    let workspace = tempfile::tempdir().expect("temporary Workspace root");
    let resource = workspace.path().join("src").join("main.rs");
    std::fs::create_dir_all(resource.parent().expect("resource parent"))
        .expect("create resource directory");
    std::fs::write(&resource, "fn main() {}").expect("create resource");
    let canonical_root = std::fs::canonicalize(workspace.path()).expect("canonical root");
    let mut observer = NativePermissionObserver::new(
        registry.clone(),
        scope.clone(),
        bus,
        Some(canonical_root),
    );
    let event = NormalizedAgentEvent::PermissionAsked {
        permission_id: "native-request-secret".to_owned(),
        native_session_id: "native-session-secret".to_owned(),
        action: "writeFile".to_owned(),
        resources: vec![resource.to_string_lossy().into_owned()],
        message: Some("Please update this file".to_owned()),
    };
    observer.on_event(&event);

    let frame = receiver.try_recv().expect("permission event published");
    let value: serde_json::Value =
        serde_json::from_slice(&frame.bytes).expect("valid permission frame");
    assert_eq!(value["type"], "turn.permission");
    assert_eq!(value["workspace_id"], "ws-one");
    assert_eq!(value["conversation_id"], "conv-one");
    assert_eq!(value["turn_id"], "turn-one");
    assert_eq!(value["retry_ordinal"], 2);
    assert_eq!(value["sequence"], 1);
    assert_eq!(value["state"], "PENDING");
    assert_eq!(value["action"], "writeFile");
    assert_eq!(value["resources"], serde_json::json!(["src/main.rs"]));
    let serialized = value.to_string();
    assert!(!serialized.contains("native-session-secret"));
    assert!(!serialized.contains("native-request-secret"));
    assert!(!serialized.contains(resource.to_string_lossy().as_ref()));

    let token = value["prompt_token"].as_str().expect("opaque token");
    registry.acknowledge_reply(&scope, token, NativePermissionDecision::AllowOnce);
    observer.on_event(&event);
    let duplicate = receiver
        .try_recv()
        .expect("duplicate permission event republishes its settled state");
    let duplicate_value: serde_json::Value =
        serde_json::from_slice(&duplicate.bytes).expect("valid duplicate frame");
    assert_eq!(duplicate_value["sequence"], 2);
    assert_eq!(duplicate_value["state"], "ANSWERED");
}

#[test]
fn native_permission_mailbox_publishes_session_end_before_discarding_prompt_scope() {
    let registry = NativePermissionRegistry::default();
    let bus = crate::transient_frames::TransientFrameBus::for_tests();
    let mut receiver = bus.subscribe();
    let scope = NativePermissionScope {
        workspace_id: "ws-end".to_owned(),
        conversation_id: "conv-end".to_owned(),
        turn_id: "turn-end".to_owned(),
        retry_ordinal: 0,
        agent_session_id: "agent-session-end".to_owned(),
        runtime_incarnation_id: "inc-end".to_owned(),
        native_session_id: "native-session-private".to_owned(),
    };
    let (sender, _receiver) = sync_channel(MAX_NATIVE_PERMISSION_COMMANDS_PER_SESSION);
    let registration = registry
        .register_mailbox(scope.clone(), sender, bus.clone())
        .expect("attempt mailbox is registered");
    let mut observer =
        NativePermissionObserver::new(registry.clone(), scope.clone(), bus, None);
    observer.on_event(&NormalizedAgentEvent::PermissionAsked {
        permission_id: "native-request-private".to_owned(),
        native_session_id: scope.native_session_id.clone(),
        action: "writeFile".to_owned(),
        resources: vec!["C:/private/file.txt".to_owned()],
        message: None,
    });
    let pending = receiver.try_recv().expect("pending prompt frame");
    let pending_value: serde_json::Value =
        serde_json::from_slice(&pending.bytes).expect("pending JSON");
    assert_eq!(pending_value["sequence"], 1);
    assert_eq!(pending_value["state"], "PENDING");

    drop(registration);
    let ended = receiver
        .try_recv()
        .expect("terminal prompt frame precedes scope removal");
    let ended_value: serde_json::Value =
        serde_json::from_slice(&ended.bytes).expect("terminal JSON");
    assert_eq!(ended_value["sequence"], 2);
    assert_eq!(ended_value["state"], "SESSION_ENDED");
    let serialized = ended_value.to_string();
    assert!(!serialized.contains("native-session-private"));
    assert!(!serialized.contains("native-request-private"));
    assert!(!serialized.contains("C:/private/file.txt"));

    let snapshot = registry.snapshot(
        &scope.workspace_id,
        &scope.conversation_id,
        &scope.turn_id,
        scope.retry_ordinal,
        &scope.agent_session_id,
        &scope.runtime_incarnation_id,
    );
    assert!(
        snapshot.items.is_empty(),
        "prompt tokens are discarded after terminal delivery"
    );
}

#[test]
fn activation_versions_derive_from_committed_starting_version() {
    assert_eq!(session_activation_versions(17), Some((17, 18)));
    assert_eq!(session_activation_versions(0), None);
    assert_eq!(session_activation_versions(u64::MAX), None);
}
use storage_core::StoreError;

#[test]
fn per_session_host_state_follows_observed_process_shutdown() {
    let order = std::cell::RefCell::new(Vec::new());
    let stopped = reconcile_per_session_host_shutdown(
        || {
            order.borrow_mut().push("STOPPING");
            Ok(())
        },
        || {
            order.borrow_mut().push("stop");
            true
        },
        || {
            order.borrow_mut().push("STOPPED");
            Ok(())
        },
    )
    .expect("observed process exit should persist STOPPED after STOPPING");
    assert!(stopped);
    assert_eq!(*order.borrow(), ["STOPPING", "stop", "STOPPED"]);

    let order = std::cell::RefCell::new(Vec::new());
    let stopped = reconcile_per_session_host_shutdown(
        || {
            order.borrow_mut().push("STOPPING");
            Ok(())
        },
        || {
            order.borrow_mut().push("stop");
            false
        },
        || {
            order.borrow_mut().push("STOPPED");
            Ok(())
        },
    )
    .expect("unconfirmed exit remains durably STOPPING");
    assert!(!stopped);
    assert_eq!(*order.borrow(), ["STOPPING", "stop"]);

    let order = std::cell::RefCell::new(Vec::new());
    let result = reconcile_per_session_host_shutdown(
        || Err("cannot persist STOPPING".to_owned()),
        || {
            order.borrow_mut().push("stop");
            true
        },
        || Ok(()),
    );
    assert!(result.is_err());
    assert!(
        order.borrow().is_empty(),
        "do not stop before durable STOPPING"
    );
}

#[test]
fn response_commit_identity_is_stable_scoped_and_contains_no_native_identifier() {
    let private_message = "native-message-canary-do-not-persist";
    let identity = provider_response_commit_identity("turn-a", 0, private_message);
    assert_eq!(
        identity,
        provider_response_commit_identity("turn-a", 0, private_message)
    );
    assert!(!identity.contains(private_message));
    assert_eq!(identity.len(), "response-sha256:".len() + 64);
    assert_ne!(
        identity,
        provider_response_commit_identity("turn-b", 0, private_message)
    );
    assert_ne!(
        identity,
        provider_response_commit_identity("turn-a", 1, private_message)
    );
    assert_ne!(
        identity,
        provider_response_commit_identity("turn-a", 0, "other-message")
    );
    assert_ne!(
        provider_response_commit_identity("a", 0, "bc"),
        provider_response_commit_identity("ab", 0, "c")
    );
}

#[test]
fn conversation_usage_attribution_prefers_reported_then_estimate_then_unknown() {
    use super::super::adapter::ReportedUsage;
    let reported = ReportedUsage {
        input_tokens: 10,
        output_tokens: 20,
        observed: true,
    };
    let usage = turn_usage(reported, 4_000, 400).expect("reported usage");
    assert_eq!(
        usage.attribution_source,
        UsageAttributionSource::ProviderReported
    );
    assert_eq!((usage.input_tokens, usage.output_tokens), (10, 20));

    // A zero-token report (fixture-style) is not provider usage: estimate instead.
    let zero = ReportedUsage {
        input_tokens: 0,
        output_tokens: 0,
        observed: true,
    };
    let usage = turn_usage(zero, 4_000, 3).expect("estimated usage");
    assert_eq!(
        usage.attribution_source,
        UsageAttributionSource::EstimatedLocal
    );
    assert_eq!(
        (usage.input_tokens, usage.output_tokens),
        (1_000, 1),
        "max(1, bytes / 4)"
    );

    // Nothing exchanged and nothing reported is UNKNOWN (None).
    assert!(turn_usage(ReportedUsage::default(), 0, 0).is_none());
    // A failed attempt with only the prompt sent estimates input and no output.
    let usage = turn_usage(ReportedUsage::default(), 40, 0).expect("input only");
    assert_eq!((usage.input_tokens, usage.output_tokens), (10, 0));
}

#[test]
fn conversation_usage_collector_uses_step_deltas_not_session_snapshots() {
    use super::super::adapter::{TurnObserver, UsageCollector};
    use super::super::normalizer::NormalizedAgentEvent;
    let mut collector = UsageCollector::default();
    collector.on_event(&NormalizedAgentEvent::UsageSnapshot {
        input_tokens: Some(100),
        output_tokens: Some(200),
    });
    collector.on_event(&NormalizedAgentEvent::UsageSnapshot {
        input_tokens: Some(120),
        output_tokens: Some(230),
    });
    collector.on_event(&NormalizedAgentEvent::UsageSnapshot {
        input_tokens: Some(130),
        output_tokens: Some(240),
    });
    collector.on_event(&NormalizedAgentEvent::StepEnded {
        input_tokens: Some(10),
        output_tokens: Some(20),
    });
    collector.on_event(&NormalizedAgentEvent::StepFailed {
        input_tokens: Some(5),
        output_tokens: Some(0),
    });
    let total = collector.snapshot();
    assert_eq!(
        (total.input_tokens, total.output_tokens, total.observed),
        (15, 20, true)
    );
}

#[test]
fn conversation_final_settlement_retries_only_transient_store_failures() {
    let mut calls = 0;
    let committed = retry_transient_store_commit(3, Duration::from_millis(1), || {
        calls += 1;
        if calls < 3 {
            Err(StoreError::Busy)
        } else {
            Ok("receipt")
        }
    });
    assert_eq!(committed.expect("third attempt commits"), "receipt");
    assert_eq!(calls, 3);

    let mut calls = 0;
    let rejected: Result<(), _> =
        retry_transient_store_commit(3, Duration::from_millis(1), || {
            calls += 1;
            Err(StoreError::Invalid(
                "CONVERSATION_RESPONSE_IDENTITY_CONFLICT".to_owned(),
            ))
        });
    assert!(matches!(rejected, Err(StoreError::Invalid(_))));
    assert_eq!(calls, 1, "a deterministic rejection is never retried");

    let mut calls = 0;
    let exhausted: Result<(), _> =
        retry_transient_store_commit(2, Duration::from_millis(1), || {
            calls += 1;
            Err(StoreError::Database("busy".to_owned()))
        });
    assert!(matches!(exhausted, Err(StoreError::Database(_))));
    assert_eq!(calls, 2);
}

#[test]
fn conversation_early_dispatch_failure_retries_settlement_and_keeps_closed_class() {
    let mut calls = 0;
    let class = settle_dispatch_failure(DispatchFailureClass::ProfileLookup, || {
        calls += 1;
        if calls == 1 {
            Err(StoreError::Busy)
        } else {
            Ok(())
        }
    });
    assert_eq!(class, DispatchFailureClass::ProfileLookup);
    assert_eq!(calls, 2, "transient settlement errors are retried");

    let class = settle_dispatch_failure(DispatchFailureClass::HostResolution, || {
        Err(StoreError::Invalid(
            "provider secret must not leak".to_owned(),
        ))
    });
    assert_eq!(class, DispatchFailureClass::Settlement);
    assert_eq!(
        class.as_str(),
        "SETTLEMENT",
        "permanent settlement details collapse to a closed class for recovery"
    );
}

#[test]
fn conversation_unavailable_host_settlement_retries_transient_store_failure() {
    let mut calls = 0;
    let result = settle_unavailable_host_attempt(|| {
        calls += 1;
        if calls == 1 {
            Err(StoreError::Busy)
        } else {
            Ok(())
        }
    });

    assert_eq!(result, Ok(()));
    assert_eq!(calls, 2, "transient no-host settlement is retried");
}

#[test]
fn conversation_dispatch_owner_registry_suppresses_exact_replay_until_worker_exits() {
    let registry = DispatchRegistry::default();
    let key = DispatchAttemptKey {
        workspace_id: "ws-1".to_owned(),
        conversation_id: "conv-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        retry_ordinal: 0,
    };

    let first = registry
        .register(key.clone())
        .expect("first dispatcher owns the attempt");
    assert!(
        registry.register(key.clone()).is_none(),
        "an exact idempotent replay must not start a competing pre-claim worker"
    );
    let another_retry = registry
        .register(DispatchAttemptKey {
            retry_ordinal: 1,
            ..key.clone()
        })
        .expect("a later retry is a distinct attempt");
    let another_conversation = registry
        .register(DispatchAttemptKey {
            conversation_id: "conv-2".to_owned(),
            ..key.clone()
        })
        .expect("attempt ownership is scoped to its Conversation");

    drop(first);
    let after_worker_exit = registry
        .register(key)
        .expect("a settled worker releases local ownership for recovery/retry");
    drop((after_worker_exit, another_retry, another_conversation));
}

#[test]
fn conversation_dispatch_claim_reconciliation_requires_exact_local_durable_owner() {
    use storage_core::conversation::{ConversationDispatchIntent, ConversationDispatchState};

    let intent = |state, owner: Option<&str>| ConversationDispatchIntent {
        workspace_id: "workspace-1".to_owned(),
        conversation_id: "conversation-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        retry_ordinal: 2,
        state,
        claimed_by_runtime_incarnation: owner.map(str::to_owned),
        created_at: "2026-11-23T00:00:00Z".to_owned(),
    };
    let local_claim = intent(ConversationDispatchState::Claimed, Some("runtime-local"));
    let remote_claim = intent(ConversationDispatchState::Claimed, Some("runtime-other"));
    let unclaimed = intent(ConversationDispatchState::Unclaimed, None);
    let malformed_claim = intent(ConversationDispatchState::Claimed, None);
    let settled = intent(ConversationDispatchState::Settled, Some("runtime-local"));

    assert_eq!(
        reconcile_dispatch_claim(Some(&local_claim), "runtime-local"),
        DispatchClaimReconciliation::Owned
    );
    assert_eq!(
        reconcile_dispatch_claim(Some(&remote_claim), "runtime-local"),
        DispatchClaimReconciliation::NotOwned
    );
    assert_eq!(
        reconcile_dispatch_claim(Some(&unclaimed), "runtime-local"),
        DispatchClaimReconciliation::Retry
    );
    assert_eq!(
        reconcile_dispatch_claim(Some(&malformed_claim), "runtime-local"),
        DispatchClaimReconciliation::MissingOrMalformed
    );
    assert_eq!(
        reconcile_dispatch_claim(Some(&settled), "runtime-local"),
        DispatchClaimReconciliation::NotOwned
    );
    assert_eq!(
        reconcile_dispatch_claim(None, "runtime-local"),
        DispatchClaimReconciliation::MissingOrMalformed
    );
}

#[test]
fn conversation_stop_signal_reaches_only_the_registered_attempt_and_is_released() {
    let directory = tempfile::tempdir().expect("temporary directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private test directory");
    }
    let store = storage_sqlite::SqliteWorkspaceStore::open(
        directory.path().join("state.sqlite3"),
        std::sync::Arc::new(storage_sqlite::FileBlobStore::new(
            directory.path().join("blobs"),
            NoKeys,
        )),
        storage_sqlite::SqliteConfig {
            writer_queue_capacity: 2,
            busy_timeout: Duration::from_secs(1),
        },
    )
    .expect("store opens");
    let supervisor = AgentSessionSupervisor::new(store, "runtime".to_owned());
    assert!(
        !supervisor.request_cancel("turn-1", 0),
        "nothing registered"
    );
    let (signal, registration) = supervisor.register_cancel("turn-1", 0);
    assert!(!signal.is_requested());
    assert!(
        !supervisor.request_cancel("turn-1", 1),
        "another retry ordinal"
    );
    assert!(!supervisor.request_cancel("turn-2", 0), "another turn");
    assert!(supervisor.request_cancel("turn-1", 0));
    assert!(signal.is_requested());
    drop(registration);
    assert!(
        !supervisor.request_cancel("turn-1", 0),
        "released when dispatch ends"
    );
}

struct NoKeys;

impl storage_sqlite::WorkspaceBlobKeyProvider for NoKeys {
    fn current_key(
        &self,
        _workspace_id: &str,
        _purpose: storage_core::BlobPurpose,
    ) -> Result<storage_sqlite::WorkspaceBlobKey, StoreError> {
        Ok(storage_sqlite::WorkspaceBlobKey {
            version: 1,
            bytes: zeroize::Zeroizing::new([7_u8; 32]),
        })
    }

    fn key_by_version(
        &self,
        workspace_id: &str,
        purpose: storage_core::BlobPurpose,
        _version: u32,
    ) -> Result<storage_sqlite::WorkspaceBlobKey, StoreError> {
        self.current_key(workspace_id, purpose)
    }
}
