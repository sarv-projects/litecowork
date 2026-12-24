#[cfg(test)]
mod initialize_validation_tests {
    use super::*;

    fn transport_with_initialize_response(result: Value) -> (CodexAppServer, Receiver<WriteJob>) {
        let (outgoing, writes) = mpsc::sync_channel(4);
        let (incoming_sender, incoming) = mpsc::sync_channel(1);
        let value = json!({"id":1,"result":result});
        let byte_count = value.to_string().len() + 1;
        let retained = Arc::new(RetentionBudget {
            wire_bytes: AtomicUsize::new(byte_count),
            events: AtomicUsize::new(1),
        });
        incoming_sender
            .send(IncomingMessage {
                value,
                permit: BytePermit {
                    retained,
                    bytes: byte_count,
                },
            })
            .expect("enqueue initialize response");

        let deadline = Instant::now() + Duration::from_secs(1);
        let lifecycle = LifecycleObservation(Arc::new(Mutex::new(LifecycleState {
            initialized: false,
            fault: None,
            process: ProcessObservation::Running,
            stop_requested: false,
            next_rpc_deadline: Some(deadline),
        })));
        let server = CodexAppServer {
            outgoing,
            incoming,
            lifecycle,
            limits: TransportLimits::default(),
            initialized: false,
            next_id: 2,
            pending: HashMap::from([(
                RpcId(1),
                PendingRpc {
                    method: RpcMethod::Initialize,
                    deadline,
                },
            )]),
            server_requests: HashMap::new(),
        };
        (server, writes)
    }

    fn valid_initialize_response() -> Value {
        json!({
            "codexHome":"/private/codex-home",
            "platformFamily":"unix",
            "platformOs":"linux",
            "userAgent":"codex/0.162.0"
        })
    }

    #[test]
    fn malformed_or_partial_initialize_never_acknowledges_or_admits_read_rpcs() {
        let responses = [
            json!({
                "codexHome":"/SENTINEL_LOCAL_CODEX_HOME",
                "platformFamily":"unix",
                "platformOs":"linux"
            }),
            json!({
                "codexHome":"/SENTINEL_LOCAL_CODEX_HOME",
                "platformFamily":"unix",
                "platformOs":"linux",
                "userAgent":17
            }),
        ];

        for response in responses {
            let (mut server, writes) = transport_with_initialize_response(response);

            assert!(matches!(
                server.poll_event(),
                Err(TransportError::InvalidMessage)
            ));
            assert!(!server.state().initialized);
            assert_eq!(server.state().fault, Some(TransportError::InvalidMessage));
            assert!(matches!(
                server.account_read(),
                Err(TransportError::InvalidMessage)
            ));
            assert!(matches!(
                server.model_list(),
                Err(TransportError::InvalidMessage)
            ));
            assert!(server.pending.is_empty());
            assert!(matches!(writes.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
    }

    #[test]
    fn valid_initialize_response_emits_exactly_one_initialized_notification() {
        let (mut server, writes) = transport_with_initialize_response(valid_initialize_response());
        let observed = Arc::new(Mutex::new(Vec::<Value>::new()));
        let writer_observed = Arc::clone(&observed);
        let writer = thread::spawn(move || {
            while let Ok(job) = writes.recv() {
                writer_observed
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(serde_json::from_slice(&job.bytes).expect("decode outbound JSONL"));
                job.ack.send(Ok(())).expect("acknowledge outbound JSONL");
            }
        });

        let event = server
            .poll_event()
            .expect("valid initialize response is accepted")
            .expect("initialize response is queued");
        assert!(matches!(
            event.kind(),
            NativeEventKind::RpcResponse {
                id: RpcId(1),
                method: RpcMethod::Initialize,
                ..
            }
        ));
        assert!(server.state().initialized);
        drop(event);
        drop(server);
        writer.join().expect("outbound writer exits");

        let observed = observed.lock().unwrap_or_else(|error| error.into_inner());
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0]["method"], "initialized");
    }

    #[test]
    fn codex_turn_request_carries_same_chat_prefix_and_prior_agent_source() {
        use storage_core::conversation::{ConversationContextMessage, ConversationContextPackage};

        let (mut server, writes) = transport_with_initialize_response(valid_initialize_response());
        let observed = Arc::new(Mutex::new(Vec::<Value>::new()));
        let writer_observed = Arc::clone(&observed);
        let writer = thread::spawn(move || {
            while let Ok(job) = writes.recv() {
                writer_observed
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(serde_json::from_slice(&job.bytes).expect("decode outbound JSONL"));
                job.ack.send(Ok(())).expect("acknowledge outbound JSONL");
            }
        });

        let initialized = server
            .poll_event()
            .expect("valid initialize response")
            .expect("initialize response event");
        drop(initialized);
        let context = ConversationContextPackage {
            conversation_id: "conversation-one".to_owned(),
            target_agent_binding_id: "binding-b".to_owned(),
            through_message_id: "user-current".to_owned(),
            omitted_message_count: 0,
            messages: vec![
                ConversationContextMessage {
                    message_id: "user-first".to_owned(),
                    role: "USER".to_owned(),
                    turn_id: Some("turn-a".to_owned()),
                    source_agent_binding_id: None,
                    content: json!([{"kind":"TEXT","text":"What did you find?"}]),
                    resource_refs: json!([]),
                    created_at: "2026-10-25T12:00:00Z".to_owned(),
                },
                ConversationContextMessage {
                    message_id: "agent-first".to_owned(),
                    role: "AGENT".to_owned(),
                    turn_id: Some("turn-a".to_owned()),
                    source_agent_binding_id: Some("binding-a".to_owned()),
                    content: json!([{"kind":"TEXT","text":"I found a race condition."}]),
                    resource_refs: json!([]),
                    created_at: "2026-10-25T12:01:00Z".to_owned(),
                },
                ConversationContextMessage {
                    message_id: "user-current".to_owned(),
                    role: "USER".to_owned(),
                    turn_id: Some("turn-b".to_owned()),
                    source_agent_binding_id: None,
                    content: json!([{"kind":"TEXT","text":"Fix that race."}]),
                    resource_refs: json!([]),
                    created_at: "2026-10-25T12:02:00Z".to_owned(),
                },
            ],
        };

        server
            .turn_start_with_conversation_context("thread-b", &context)
            .expect("send the same-chat context to the selected agent");
        drop(server);
        writer.join().expect("outbound writer exits");

        let observed = observed.lock().unwrap_or_else(|error| error.into_inner());
        let turn = observed
            .iter()
            .find(|message| message["method"] == "turn/start")
            .expect("Codex turn/start request");
        assert_eq!(turn["params"]["threadId"], "thread-b");
        let input = turn["params"]["input"][0]["text"]
            .as_str()
            .expect("text input");
        let transcript: Value =
            serde_json::from_str(input.split_once('\n').expect("instruction separator").1)
                .expect("valid transcript JSON");
        assert_eq!(transcript["conversation_id"], "conversation-one");
        assert_eq!(transcript["through_message_id"], "user-current");
        assert_eq!(transcript["messages"][0]["message_id"], "user-first");
        assert_eq!(
            transcript["messages"][1]["source_agent_binding_id"],
            "binding-a"
        );
        assert_eq!(transcript["messages"][2]["content"][0], "Fix that race.");
        assert_eq!(transcript["messages"].as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn codex_home_guard_rejects_relative_and_traversal_and_binds_env() {
        assert_eq!(
            CodexHomeGuard::prepare(PathBuf::from("relative/codex")),
            Err(TransportError::InvalidRequestInput)
        );
        let temp_base = std::env::temp_dir().join("litecowork-codex-home-guard-test");
        let traversal = temp_base.join("..").join("escaped");
        assert_eq!(
            CodexHomeGuard::prepare(traversal),
            Err(TransportError::InvalidRequestInput)
        );

        let guard = CodexHomeGuard::prepare(temp_base.clone()).expect("prepare isolated CODEX_HOME");
        assert_eq!(guard.path(), temp_base.as_path());
        assert!(guard.path().is_dir());
        let mut env = NativeEnvironment::default();
        guard.apply_to_environment(&mut env);
        assert_eq!(env.codex_home.as_deref(), Some(temp_base.as_os_str()));
        let _ = std::fs::remove_dir_all(&temp_base);
    }
}
