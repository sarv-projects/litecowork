#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn launch_catalog_selects_by_exact_identity_never_brand_match() {
        assert_eq!(acp_launch_catalog().len(), 4);
        let claude =
            select_launch_entry(AcpProvider::ClaudeAgentSdk).expect("Claude SDK ACP entry");
        assert_eq!(claude.executable_identity, "claude-agent-acp");
        assert!(claude.launch_args.is_empty());
        assert_eq!(claude.acp_protocol_version, ACP_PROTOCOL_VERSION);

        let codex =
            select_launch_entry(AcpProvider::CodexAppServer).expect("Codex App Server ACP entry");
        assert_eq!(codex.executable_identity, "codex-acp");
        assert!(codex.launch_args.is_empty());
        assert_eq!(codex.acp_protocol_version, ACP_PROTOCOL_VERSION);

        let devin = select_launch_entry(AcpProvider::DevinCli).expect("Devin CLI ACP entry");
        assert_eq!(devin.executable_identity, "devin");
        assert_eq!(devin.launch_args, &["acp"]);
        assert_eq!(devin.acp_protocol_version, ACP_PROTOCOL_VERSION);

        let antigravity = select_launch_entry(AcpProvider::AntigravityCli)
            .expect("Antigravity CLI ACP entry");
        assert_eq!(antigravity.executable_identity, "agy");
        assert_eq!(antigravity.launch_args, &["acp"]);
        assert_eq!(antigravity.acp_protocol_version, ACP_PROTOCOL_VERSION);
        // OpenCode v2 HTTP is deliberately not an ACP launch target.
        assert!(acp_launch_catalog().iter().all(|entry| {
            !["opencode", "codex", "claude", "claude-code-acp"].contains(&entry.executable_identity)
        }));
    }

    #[test]
    fn acp_v1_contract_pin_matches_the_handwritten_client_source() {
        use sha2::{Digest, Sha256};

        let manifest_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agents/acp/v1-pin.json");
        let manifest_text = std::fs::read_to_string(&manifest_path)
            .unwrap_or_else(|error| panic!("read ACP pin {}: {error}", manifest_path.display()));
        let manifest: serde_json::Value = serde_json::from_str(&manifest_text).unwrap();

        assert_eq!(manifest["schema_version"], json!(1));
        assert_eq!(ACP_PROTOCOL_VERSION, 1);
        assert_eq!(
            manifest["protocol"]["wire_version"],
            json!(ACP_PROTOCOL_VERSION)
        );
        assert_eq!(manifest["protocol"]["schema_release"], "schema-v1.34.1");
        assert_eq!(
            manifest["protocol"]["upstream_tag_object"],
            "086583ed5365d124a205f8448ce216b4c103f6f5"
        );
        assert_eq!(
            manifest["protocol"]["upstream_commit"],
            "17747b91cd79442e796204b85cad7112bcc876b0"
        );
        assert_eq!(manifest["protocol"]["schema_path"], "schema/v1/schema.json");
        assert_eq!(
            manifest["protocol"]["schema_sha256"],
            "79fbeccc5cb5668259ee35ff7440ffd79eaf813742366ac06f707b98bbf789db"
        );
        assert_eq!(manifest["protocol"]["meta_path"], "schema/v1/meta.json");
        assert_eq!(
            manifest["protocol"]["meta_sha256"],
            "061edb6efa8fb2aa2792459a86ec7268de5fe665bba48b2ffe7939df01481f88"
        );
        assert_eq!(
            manifest["protocol"]["negotiation_policy"],
            "The client requests and accepts exactly the pinned wire_version; no caller-selectable preview negotiation"
        );

        // Git checkouts may use CRLF on Windows and LF on Linux. Pin the
        // canonical LF source so the same reviewed client has one digest on
        // every supported release row.
        let client_source = include_str!("acp_client.rs").replace("\r\n", "\n");
        let client_sha = hex::encode(Sha256::digest(client_source.as_bytes()));
        assert_eq!(manifest["litecowork"]["sdk_dependency"], json!(false));
        assert_eq!(
            manifest["litecowork"]["client_source_path"],
            "apps/litecoworkd/src/agents/acp_client.rs"
        );
        assert_eq!(
            manifest["litecowork"]["client_source_hash_normalization"],
            "CRLF normalized to LF before SHA-256"
        );
        assert_eq!(manifest["litecowork"]["client_source_sha256"], client_sha);
        assert_eq!(
            manifest["litecowork"]["client_requests"],
            json!(["initialize", "session/new", "session/prompt"])
        );
        assert_eq!(
            manifest["litecowork"]["client_notifications"],
            json!(["session/cancel"])
        );
        assert_eq!(
            manifest["litecowork"]["agent_notifications"],
            json!(["session/update"])
        );
        assert_eq!(
            manifest["litecowork"]["agent_requests"],
            json!([
                "session/request_permission",
                "fs/read_text_file",
                "fs/write_text_file",
                "terminal/create",
                "terminal/output",
                "terminal/kill",
                "terminal/release"
            ])
        );
    }

    #[test]
    fn acp_session_update_correlates_on_envelope_session_id() {
        let params = json!({
            "sessionId": "sess_a",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"text": "hi"}}
        });
        assert_eq!(
            parse_acp_session_update("sess_a", &params),
            Some(AcpSessionUpdate::AgentMessageChunk {
                text: "hi".to_owned()
            })
        );
        // A foreign session update cannot mutate another session's state.
        assert_eq!(parse_acp_session_update("sess_b", &params), None);
    }

    #[test]
    fn acp_unknown_update_is_distinguished_from_foreign() {
        let params = json!({
            "sessionId": "sess_a",
            "update": {"sessionUpdate": "invented_update"}
        });
        assert_eq!(
            parse_acp_session_update("sess_a", &params),
            Some(AcpSessionUpdate::Unknown)
        );
    }

    #[test]
    fn stream_budget_validity_is_bounded_and_ordered() {
        assert!(StreamBudget::default().is_valid());
        let bad = StreamBudget {
            idle_timeout: Duration::from_secs(1),
            poll_interval: Duration::from_secs(2),
            hard_ceiling: Duration::from_secs(10),
            ..StreamBudget::default()
        };
        assert!(!bad.is_valid());
    }

    #[test]
    fn turn_failures_have_stable_safe_reason_codes() {
        assert_eq!(
            TurnFailure::MissingExecutable.reason_code(),
            "ADAPTER_EXECUTABLE_MISSING"
        );
        assert_eq!(TurnFailure::Timeout.reason_code(), "AGENT_TURN_TIMEOUT");
        assert_eq!(
            TurnFailure::ProviderError.reason_code(),
            "AGENT_PROVIDER_ERROR"
        );
    }
}

/// Offline fixture-replay tests for the adapter drive loop and normalization.
///
/// These exercise the exact stream-driving path `drive_turn` uses, replacing
/// only the live socket with a synthetic, pinned-source contract event fixture. The
/// module name carries the `selected_adapter_conversation` and
/// `opencode_turn_fixture` filter substrings so the task's `cargo test` filters
/// select them.
#[cfg(test)]
mod selected_adapter_conversation_opencode_turn_fixture_tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::VecDeque;

    const FIXTURE: &str = include_str!("fixtures/opencode_v2_0_32_contract_events.jsonl");
    const FIXTURE_SESSION: &str = "ses_fixture_0001";

    #[test]
    fn runtime_permission_commands_are_serviced_before_each_provider_poll() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct ControlObservedSource(Arc<AtomicUsize>);
        impl RawEventSource for ControlObservedSource {
            fn next_raw(&mut self, _timeout: Duration) -> Result<Option<RawEvent>, OpenCodeError> {
                assert!(
                    self.0.load(Ordering::SeqCst) > 0,
                    "Runtime control must be drained before waiting on provider events"
                );
                Err(OpenCodeError::StreamClosed)
            }
        }

        let serviced = Arc::new(AtomicUsize::new(0));
        let mut source = ControlObservedSource(Arc::clone(&serviced));
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let control = Arc::clone(&serviced);
        let mut service_control = move || {
            control.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };

        let result = drive_opencode_stream_observed_with_control(
            &mut source,
            &mut normalizer,
            StreamBudget::default(),
            Instant::now(),
            None,
            &mut || false,
            None,
            &mut service_control,
        );

        // Outside Stop, stream EOF is Transport. EmptyResponse is reserved for a
        // succeeded execution with no user-visible text. After an acknowledged
        // interrupt, the same EOF maps to StopUnconfirmed (see eof_after_abort).
        assert_eq!(result, Err(TurnFailure::Transport));
        assert_eq!(serviced.load(Ordering::SeqCst), 1);
    }

    /// Replays committed fixture lines as raw events. A `None`-yielding variant
    /// can be interleaved to simulate heartbeat quiet for the watchdog test.
    struct FixtureSource {
        frames: VecDeque<Option<RawEvent>>,
    }

    impl FixtureSource {
        fn from_fixture() -> Self {
            let frames = FIXTURE
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| {
                    let data: Value = serde_json::from_str(line).expect("fixture line is JSON");
                    Some(RawEvent {
                        event_type: None,
                        data,
                    })
                })
                .collect();
            Self { frames }
        }
    }

    impl RawEventSource for FixtureSource {
        fn next_raw(&mut self, _timeout: Duration) -> Result<Option<RawEvent>, OpenCodeError> {
            match self.frames.pop_front() {
                Some(frame) => Ok(frame),
                // Exhausted: behave like a closed stream.
                None => Err(OpenCodeError::StreamClosed),
            }
        }
    }

    #[test]
    fn conversation_turn_delta_fixture_stream_publishes_the_answer_without_reasoning() {
        use crate::transient_frames::{TransientFrameBus, TurnFramePublisher};
        // A private bus keeps this test independent of the process-wide one.
        let bus = TransientFrameBus::for_tests();
        let mut rx = bus.subscribe();
        let mut publisher = TurnFramePublisher::new(bus, "ws", "conv", "turn", "session-1", 0);
        let mut source = FixtureSource::from_fixture();
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream_observed(
            &mut source,
            &mut normalizer,
            StreamBudget::default(),
            Instant::now(),
            None,
            &mut || false,
            Some(&mut publisher),
        )
        .expect("fixture drives to completion");
        publisher.finish();
        let TurnObservation::Completed { answer_text } = observation else {
            panic!("expected Completed");
        };
        let mut streamed = String::new();
        while let Ok(frame) = rx.try_recv() {
            let value: Value = serde_json::from_slice(&frame.bytes).expect("frame json");
            streamed.push_str(value["text_delta"].as_str().expect("delta text"));
        }
        assert_eq!(
            streamed, answer_text,
            "transient text equals the committed answer"
        );
        assert!(!streamed.contains("REASONING"));
    }

    #[test]
    fn opencode_turn_fixture_replays_deterministically_to_completed() {
        let mut source = FixtureSource::from_fixture();
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream(
            &mut source,
            &mut normalizer,
            StreamBudget::default(),
            Instant::now(),
        )
        .expect("fixture drives to a terminal observation");

        // The execution terminal arrives after the full text boundary, so the
        // turn completes with the accumulated answer and no reasoning text.
        match observation {
            TurnObservation::Completed { answer_text } => {
                assert_eq!(answer_text, "I will update the file. Done.");
                assert!(!answer_text.contains("REASONING"));
                assert!(!answer_text.contains("REDACTED"));
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        // The foreign-session text frame and the invented event are dropped and
        // counted; neither mutated the answer.
        let counters = normalizer.counters();
        assert_eq!(counters.foreign_session, 1, "foreign text frame dropped");
        assert_eq!(counters.unknown, 1, "invented event dropped");
    }

    #[test]
    fn opencode_turn_fixture_contains_no_credential_handle_or_prompt_body() {
        // The committed fixture must not carry secrets, handles or prompt text.
        // Exclude the usage-metadata `tokens` field (token counts, not a
        // credential) before scanning for secret-bearing substrings.
        let lowered = FIXTURE
            .to_ascii_lowercase()
            .replace("\"tokens\"", "\"usage\"");
        for forbidden in [
            "authorization",
            "password",
            "bearer",
            "api_key",
            "apikey",
            "access_token",
            "secret",
            "cookie",
        ] {
            assert!(!lowered.contains(forbidden), "fixture leaks `{forbidden}`");
        }
        // Reasoning and provider-supplied explanations are redacted placeholders.
        assert!(FIXTURE.contains("[REASONING REDACTED]"));
        assert!(FIXTURE.contains("REDACTED"));
    }

    #[test]
    fn selected_adapter_conversation_bounds_a_quiet_stream_by_idle_timeout() {
        // A source that only ever yields quiet (no complete event) must be
        // bounded by the idle watchdog, not run forever, and must not fabricate
        // an answer.
        struct QuietSource;
        impl RawEventSource for QuietSource {
            fn next_raw(&mut self, _timeout: Duration) -> Result<Option<RawEvent>, OpenCodeError> {
                Ok(None)
            }
        }
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let budget = StreamBudget {
            idle_timeout: Duration::from_millis(30),
            poll_interval: Duration::from_millis(5),
            hard_ceiling: Duration::from_secs(1),
            ..StreamBudget::default()
        };
        let observation =
            drive_opencode_stream(&mut QuietSource, &mut normalizer, budget, Instant::now());
        assert_eq!(observation, Err(TurnFailure::Timeout));
    }

    #[test]
    fn selected_adapter_conversation_timeout_after_provisional_text_does_not_complete() {
        // Batch-1 exit: streamed text is provisional until execution settles.
        // Idle/hard timeout after partial text must be Timeout — never Completed
        // from provisional text and never CANCELLED fabricated from EOF.
        let mut frames = std::collections::VecDeque::new();
        frames.push_back(Ok(Some(RawEvent {
            event_type: Some("session.text.delta".to_owned()),
            data: json!({"id":"evt_delta","created":1,"type":"session.text.delta","data":{
                "sessionID":FIXTURE_SESSION,"assistantMessageID":"m","ordinal":0,"delta":"partial"}}),
        })));
        let mut source = ScriptedSource {
            frames,
            then_quiet: true,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let budget = StreamBudget {
            idle_timeout: Duration::from_millis(40),
            poll_interval: Duration::from_millis(5),
            hard_ceiling: Duration::from_secs(2),
            ..StreamBudget::default()
        };
        let observation =
            drive_opencode_stream_cancellable(
                &mut source,
                &mut normalizer,
                budget,
                Instant::now(),
                None,
                &mut || false,
            );
        assert_eq!(observation, Err(TurnFailure::Timeout));
    }

    #[test]
    fn selected_adapter_conversation_stream_close_without_execution_is_transport_failure() {
        // A completed text part does not settle the enclosing provider execution.
        let lines: Vec<&str> = FIXTURE
            .lines()
            .filter(|line| !line.trim().is_empty())
            .take_while(|line| !line.contains("session.execution.succeeded"))
            .collect();
        let frames = lines
            .into_iter()
            .map(|line| {
                let data: Value = serde_json::from_str(line).expect("json");
                Some(RawEvent {
                    event_type: None,
                    data,
                })
            })
            .collect();
        let mut source = FixtureSource { frames };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream(
            &mut source,
            &mut normalizer,
            StreamBudget::default(),
            Instant::now(),
        );
        assert_eq!(observation, Err(TurnFailure::Transport));
    }

    #[test]
    fn opencode_event_normalizer_drops_foreign_and_unknown_from_the_fixture() {
        // Drive the fixture to execution completion and confirm every drop class is counted, so
        // an uncorrelated or foreign-session frame can never mutate state
        // (AC-008). The foreign text frame and the invented event both precede
        // the terminal idle, so the drive observes and drops both.
        let mut source = FixtureSource::from_fixture();
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let _ = drive_opencode_stream(
            &mut source,
            &mut normalizer,
            StreamBudget::default(),
            Instant::now(),
        );
        let counters = normalizer.counters();
        assert_eq!(counters.foreign_session, 1);
        assert_eq!(counters.unknown, 1);
        assert_eq!(counters.uncorrelated, 0);
    }

    /// A source that yields scripted frames, then goes quiet (or closes).
    struct ScriptedSource {
        frames: std::collections::VecDeque<Result<Option<RawEvent>, OpenCodeError>>,
        then_quiet: bool,
    }

    impl RawEventSource for ScriptedSource {
        fn next_raw(&mut self, timeout: Duration) -> Result<Option<RawEvent>, OpenCodeError> {
            match self.frames.pop_front() {
                Some(frame) => frame,
                None if self.then_quiet => {
                    std::thread::sleep(timeout.min(Duration::from_millis(2)));
                    Ok(None)
                }
                None => Err(OpenCodeError::StreamClosed),
            }
        }
    }

    fn interrupted_frame() -> RawEvent {
        RawEvent {
            event_type: Some("session.execution.interrupted".to_owned()),
            data: json!({
                "id":"evt_stop_fixture",
                "created":1,
                "type":"session.execution.interrupted",
                "data":{"sessionID":FIXTURE_SESSION,"reason":"user"}
            }),
        }
    }

    fn stop_budget() -> StreamBudget {
        StreamBudget {
            idle_timeout: Duration::from_millis(500),
            poll_interval: Duration::from_millis(5),
            hard_ceiling: Duration::from_secs(5),
            quiescence_timeout: Duration::from_millis(40),
        }
    }

    #[test]
    fn selected_adapter_conversation_stop_interrupts_once_and_reports_observed_quiescence() {
        let cancel = CancelSignal::new();
        cancel.request();
        let mut source = ScriptedSource {
            frames: [Ok(Some(interrupted_frame()))].into_iter().collect(),
            then_quiet: false,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let mut interrupts = 0;
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || {
                interrupts += 1;
                true
            },
        );
        assert_eq!(observation, Ok(TurnObservation::Stopped));
        assert_eq!(interrupts, 1, "the interrupt is sent exactly once");
    }

    #[test]
    fn selected_adapter_conversation_eof_after_abort_does_not_confirm_stop() {
        let cancel = CancelSignal::new();
        cancel.request();
        let mut source = ScriptedSource {
            frames: Default::default(),
            then_quiet: false,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || true,
        );
        assert_eq!(observation, Ok(TurnObservation::StopUnconfirmed));
    }

    #[test]
    fn selected_adapter_conversation_stop_without_quiescence_is_unconfirmed_not_stopped() {
        let cancel = CancelSignal::new();
        cancel.request();
        let mut source = ScriptedSource {
            frames: std::collections::VecDeque::new(),
            then_quiet: true,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || true,
        );
        assert_eq!(observation, Ok(TurnObservation::StopUnconfirmed));
    }

    #[test]
    fn selected_adapter_conversation_unacknowledged_interrupt_is_unconfirmed() {
        let cancel = CancelSignal::new();
        cancel.request();
        let mut source = ScriptedSource {
            frames: std::collections::VecDeque::new(),
            then_quiet: true,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || false,
        );
        assert_eq!(observation, Ok(TurnObservation::StopUnconfirmed));
    }

    #[test]
    fn selected_adapter_conversation_completion_before_the_stop_request_stays_completed() {
        // The terminal text and execution success arrive before Stop: completion wins.
        let cancel = CancelSignal::new();
        let mut frames = std::collections::VecDeque::new();
        frames.push_back(Ok(Some(RawEvent {
            event_type: Some("session.text.ended".to_owned()),
            data: json!({"id":"evt_text","created":1,"type":"session.text.ended","data":{
                "sessionID":FIXTURE_SESSION,"assistantMessageID":"m","ordinal":0,"text":"done"}}),
        })));
        frames.push_back(Ok(Some(RawEvent {
            event_type: None,
            data: json!({"id":"evt_done","created":2,"type":"session.execution.succeeded","data":{"sessionID":FIXTURE_SESSION}}),
        })));
        let mut source = ScriptedSource {
            frames,
            then_quiet: false,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let mut interrupts = 0;
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || {
                interrupts += 1;
                true
            },
        );
        assert_eq!(
            observation,
            Ok(TurnObservation::Completed {
                answer_text: "done".to_owned()
            })
        );
        assert_eq!(interrupts, 0);
    }

    #[test]
    fn selected_adapter_conversation_completion_observed_during_stop_wins_the_race() {
        // The stop request has already been sent, but the native stream then reports
        // a completed text event followed by execution success. The observed answer is the
        // winning outcome; quiescence alone must not relabel it as Stopped.
        let cancel = CancelSignal::new();
        cancel.request();
        let mut frames = std::collections::VecDeque::new();
        frames.push_back(Ok(Some(RawEvent {
            event_type: Some("session.text.ended".to_owned()),
            data: json!({"id":"evt_text","created":1,"type":"session.text.ended","data":{
                "sessionID":FIXTURE_SESSION,"assistantMessageID":"m","ordinal":0,"text":"completed during stop"}}),
        })));
        frames.push_back(Ok(Some(RawEvent {
            event_type: None,
            data: json!({"id":"evt_done","created":2,"type":"session.execution.succeeded","data":{"sessionID":FIXTURE_SESSION}}),
        })));
        let mut source = ScriptedSource {
            frames,
            then_quiet: false,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let mut interrupts = 0;
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || {
                interrupts += 1;
                true
            },
        );
        assert_eq!(
            observation,
            Ok(TurnObservation::Completed {
                answer_text: "completed during stop".to_owned()
            })
        );
        assert_eq!(interrupts, 1, "the interrupt was sent exactly once");
    }

    #[test]
    fn selected_adapter_conversation_provider_failure_observed_during_stop_wins_the_race() {
        let cancel = CancelSignal::new();
        cancel.request();
        let mut source = ScriptedSource {
            frames: [Ok(Some(RawEvent {
                event_type: Some("session.execution.failed".to_owned()),
                data: json!({"id":"evt_failed","created":1,"type":"session.execution.failed","data":{
                    "sessionID":FIXTURE_SESSION,"error":{"name":"ProviderError"}
                }}),
            }))]
            .into_iter()
            .collect(),
            then_quiet: false,
        };
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        let observation = drive_opencode_stream_cancellable(
            &mut source,
            &mut normalizer,
            stop_budget(),
            Instant::now(),
            Some(&cancel),
            &mut || true,
        );
        assert_eq!(observation, Err(TurnFailure::ProviderError));
    }

    #[test]
    fn opencode_turn_fixture_execution_failure_maps_to_typed_failure() {
        let data = json!({"id":"evt_failed","created":1,"type":"session.execution.failed","data":{
            "sessionID":FIXTURE_SESSION,"error":{"name":"ProviderError"}
        }});
        let mut normalizer = OpenCodeEventNormalizer::new(FIXTURE_SESSION);
        assert_eq!(
            normalizer.normalize(None, &data),
            Some(NormalizedAgentEvent::ExecutionSettled {
                outcome: ExecutionOutcome::Failed
            })
        );
    }
}
