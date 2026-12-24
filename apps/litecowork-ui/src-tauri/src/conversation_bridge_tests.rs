#[cfg(test)]
mod rich_presentation_response_tests {
    use super::*;

    fn response() -> serde_json::Value {
        serde_json::json!({
            "workspace_id":"workspace-1", "conversation_id":"conversation-1", "message_id":"message-1",
            "presentation_id":"presentation-1", "schema_version":1, "renderer_contract_version":1,
            "semantic_content_digest":format!("sha256:{}", "a".repeat(64)),
            "document_digest":format!("sha256:{}", "b".repeat(64)), "document_size_bytes":128,
            "document":{"schema_version":1}
        })
    }

    #[test]
    fn rich_presentation_response_is_bound_to_selected_records_and_closed() {
        let expected_digest = format!("sha256:{}", "a".repeat(64));
        let value = response();
        assert!(valid_rich_presentation_response(
            &value,
            "workspace-1",
            "conversation-1",
            "message-1",
            "presentation-1",
            &expected_digest
        ));
        let mut foreign = value.clone();
        foreign["workspace_id"] = serde_json::json!("workspace-2");
        assert!(!valid_rich_presentation_response(
            &foreign,
            "workspace-1",
            "conversation-1",
            "message-1",
            "presentation-1",
            &expected_digest
        ));
        let mut unexpected = value;
        unexpected["agent_session_id"] = serde_json::json!("private");
        assert!(!valid_rich_presentation_response(
            &unexpected,
            "workspace-1",
            "conversation-1",
            "message-1",
            "presentation-1",
            &expected_digest
        ));
    }

    #[test]
    fn rich_presentation_route_ids_and_digests_are_path_safe() {
        assert!(valid_id("presentation_1-2"));
        assert!(!valid_id("../other"));
        assert!(!valid_id("presentation/other"));
        assert!(valid_digest(&format!("sha256:{}", "0".repeat(64))));
        assert!(!valid_digest(&format!("sha256:{}", "A".repeat(64))));
    }
}

#[cfg(test)]
mod conversation_cursor_tests {
    use super::valid_cursor;

    #[test]
    fn conversation_cursor_is_bounded_and_url_safe() {
        assert!(valid_cursor("eyJ3b3Jrc3BhY2VfaWQiOiJ3b3Jrc3BhY2UtMSJ9"));
        assert!(valid_cursor(&"a".repeat(2048)));
        assert!(!valid_cursor(""));
        assert!(!valid_cursor("../another-workspace"));
        assert!(!valid_cursor("cursor=value"));
        assert!(!valid_cursor(&"a".repeat(2049)));
    }
}

#[cfg(test)]
mod create_recovery_tests {
    use super::*;
    use crate::conversation_create_journal::{
        ConversationCreateJournal, PendingConversationCreate, PendingConversationSend,
    };
    use operator_ipc::ResponseHeader;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEST_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(1);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "litecowork-conversation-bridge-{}-{}",
                std::process::id(),
                TEST_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).expect("create unique temporary directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pending() -> PendingConversationCreate {
        PendingConversationCreate {
            workspace_id: "workspace-1".to_owned(),
            title: Some("Draft".to_owned()),
            request_id: "request-1".to_owned(),
            first_turn: None,
        }
    }

    fn pending_send(conversation_id: &str, request_id: &str) -> PendingConversationSend {
        PendingConversationSend {
            workspace_id: "workspace-1".to_owned(),
            conversation_id: conversation_id.to_owned(),
            request_id: request_id.to_owned(),
            content: serde_json::json!([{"kind":"TEXT","text":"Keep this draft"}]),
            resource_refs: serde_json::json!([]),
            agent_binding_id: Some("binding-1".to_owned()),
            presentation_preference: Some("RICH".to_owned()),
            attachment_labels: Vec::new(),
        }
    }

    fn local_response(status: u16, body: &str) -> LocalOperatorResponse {
        let budget = InFlightBodyBudget::new(body.len().max(1)).expect("create response budget");
        let frame = ResponseFrame::new(
            ResponseHeader {
                protocol_version: PROTOCOL_VERSION,
                request_id: "test-response".to_owned(),
                status,
                headers: Vec::new(),
                body_length: body.len() as u64,
            },
            body.as_bytes().to_vec(),
            &budget,
        )
        .expect("construct bounded local response");
        let (header, body) = frame.into_parts();
        LocalOperatorResponse {
            status: header.status,
            headers: header.headers,
            body,
            body_offset: 0,
        }
    }

    #[test]
    fn confirmed_client_rejection_clears_only_the_exact_pending_request() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let rejected = pending();
        let other = PendingConversationCreate {
            workspace_id: "workspace-2".to_owned(),
            title: Some("Draft".to_owned()),
            request_id: "request-2".to_owned(),
            first_turn: None,
        };
        journal
            .record(rejected.clone())
            .expect("pending rejected request");
        journal
            .record(other.clone())
            .expect("unrelated pending request");

        let error = read_create_response(
            local_response(422, r#"{"error":{"message":"title rejected"}}"#),
            &journal,
            &rejected.workspace_id,
            &rejected.request_id,
        )
        .expect_err("client rejection is returned to the UI");

        assert_eq!(error, "title rejected");
        assert_eq!(
            journal.list().expect("unrelated entry remains"),
            vec![other]
        );
    }

    #[test]
    fn server_failure_and_malformed_success_preserve_the_ambiguous_request() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let request = pending();
        journal.record(request.clone()).expect("pending request");

        let transport_failure: Result<LocalOperatorResponse, String> =
            Err("connection closed after request send".to_owned());
        assert!(
            transport_failure
                .and_then(|response| {
                    read_create_response(
                        response,
                        &journal,
                        &request.workspace_id,
                        &request.request_id,
                    )
                })
                .is_err()
        );
        assert_eq!(
            journal.list().expect("transport failure keeps request"),
            vec![request.clone()]
        );

        assert!(
            read_create_response(
                local_response(503, r#"{"error":{"message":"unavailable"}}"#),
                &journal,
                &request.workspace_id,
                &request.request_id,
            )
            .is_err()
        );
        assert_eq!(
            journal.list().expect("5xx keeps request"),
            vec![request.clone()]
        );

        assert!(
            read_create_response(
                local_response(200, "not-json"),
                &journal,
                &request.workspace_id,
                &request.request_id,
            )
            .is_err()
        );
        assert_eq!(
            journal.list().expect("malformed success keeps request"),
            vec![request]
        );
    }

    #[test]
    fn typed_precommit_send_refusal_is_structured_until_exact_ui_acknowledgement() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let rejected = pending_send("conversation-1", "send-1");
        let unrelated = pending_send("conversation-2", "send-2");
        journal
            .record_send(rejected.clone())
            .expect("record exact rejected send");
        journal
            .record_send(unrelated.clone())
            .expect("record unrelated pending send");

        let refusal = read_send_response(
            local_response(
                422,
                r#"{"error":{"code":"AGENT_UNAVAILABLE","message":"Choose an available agent","retryable":false,"correlation_id":"correlation-1","details":null}}"#,
            ),
        )
        .expect("typed refusal is returned as a closed outcome");
        assert_eq!(
            refusal,
            serde_json::json!({
                "kind":"REFUSED",
                "status":422,
                "code":"AGENT_UNAVAILABLE",
                "message":"Choose an available agent"
            })
        );
        let contradictory_retryable_refusal = read_send_response(local_response(
            422,
            r#"{"error":{"code":"AGENT_UNAVAILABLE","message":"Choose an available agent","retryable":true,"correlation_id":"correlation-3","details":null}}"#,
        ))
        .expect_err("retryable outcomes must remain unresolved even with a precommit status/code");
        assert_eq!(contradictory_retryable_refusal, "Choose an available agent");
        assert_eq!(
            journal
                .list_sends()
                .expect("row stays until UI acknowledges"),
            vec![rejected.clone(), unrelated.clone()]
        );
        journal
            .acknowledge_send(
                &rejected.workspace_id,
                &rejected.conversation_id,
                &rejected.request_id,
            )
            .expect("UI can acknowledge only the exact typed refusal");
        assert_eq!(
            journal.list_sends().expect("unrelated send survives"),
            vec![unrelated.clone()]
        );

        let ambiguous = read_send_response(
            local_response(
                503,
                r#"{"error":{"code":"DEPENDENCY_UNAVAILABLE","message":"Provider admission unavailable","retryable":true,"correlation_id":"correlation-2","details":null}}"#,
            ),
        )
        .expect_err("post-commit provider failure is not treated as a precommit refusal");
        assert_eq!(ambiguous, "Provider admission unavailable");
        assert_eq!(
            journal.list_sends().expect("ambiguous request survives"),
            vec![unrelated]
        );
    }

    #[test]
    fn admitted_send_outcome_stays_journaled_until_exact_ui_acknowledgement() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let pending = pending_send("conversation-1", "send-1");
        journal
            .record_send(pending.clone())
            .expect("record exact send before dispatch");

        let receipt = serde_json::json!({
            "turn_id": "turn-1",
            "conversation_id": "conversation-1",
            "user_message_id": "message-1",
            "status": "OPEN",
            "accepted_at": "2026-11-20T10:15:30Z",
            "correlation_id": "correlation-1",
            "presentation_preference": "RICH"
        });
        let outcome = admitted_send_outcome(receipt.clone(), "conversation-1", "RICH")
            .expect("valid receipt returns a structured outcome");
        assert_eq!(
            outcome,
            serde_json::json!({"kind":"ADMITTED","receipt":receipt})
        );
        assert_eq!(
            journal
                .list_sends()
                .expect("receipt alone does not remove recovery row"),
            vec![pending.clone()]
        );

        journal
            .acknowledge_send(
                &pending.workspace_id,
                &pending.conversation_id,
                &pending.request_id,
            )
            .expect("UI acknowledges exact identity after receiving outcome");
        assert!(
            journal
                .list_sends()
                .expect("acknowledged row is cleared")
                .is_empty()
        );
    }

    #[test]
    fn local_operator_client_initialization_failure_clears_before_any_post() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let request = pending();
        journal
            .record(request.clone())
            .expect("journal before client setup");
        let mut post_started = false;

        let initialized: Result<(), String> =
            initialize_create_client(&journal, &request.workspace_id, &request.request_id, || {
                Err("Local Operator initialization failed".to_owned())
            });
        if initialized.is_ok() {
            post_started = true;
        }

        assert_eq!(
            initialized.unwrap_err(),
            "Local Operator initialization failed"
        );
        assert!(!post_started);
        assert!(
            journal
                .list()
                .expect("preflight failure clears request")
                .is_empty()
        );
    }

    #[test]
    fn send_journal_failure_prevents_dispatch() {
        let directory = TestDirectory::new();
        let journal = ConversationCreateJournal::new(directory.path());
        let journal_file = directory
            .path()
            .join("conversation-create-recovery")
            .join("pending.v1.json");
        fs::create_dir_all(&journal_file).expect("create an unreadable journal-file directory");
        let mut dispatch_started = false;

        let result =
            record_send_before_dispatch(&journal, pending_send("conversation-1", "send-1"), || {
                dispatch_started = true;
                Ok(())
            });

        assert!(
            result.is_err(),
            "unsafe journal storage must refuse the send"
        );
        assert!(
            !dispatch_started,
            "HTTP dispatch must not start without a journal"
        );
    }
}

#[cfg(test)]
mod conversation_turn_receipt_tests {
    use super::*;

    fn receipt(status: &str) -> serde_json::Value {
        serde_json::json!({
            "turn_id": "turn-1",
            "conversation_id": "conversation-1",
            "user_message_id": "message-1",
            "status": status,
            "accepted_at": "2026-11-20T10:15:30Z",
            "correlation_id": "correlation-1",
            "presentation_preference": "RICH"
        })
    }

    #[test]
    fn send_receipt_must_match_scope_preference_and_closed_contract() {
        for status in [
            "OPEN",
            "RUNNING",
            "WAITING_USER",
            "WAITING_DEPENDENCY",
            "CANCEL_REQUESTED",
            "COMPLETED",
            "FAILED",
            "CANCELLED",
        ] {
            assert!(valid_conversation_turn_receipt(
                &receipt(status),
                "conversation-1",
                "RICH"
            ));
        }

        assert!(!valid_conversation_turn_receipt(
            &receipt("OPEN"),
            "conversation-2",
            "RICH"
        ));
        assert!(!valid_conversation_turn_receipt(
            &receipt("OPEN"),
            "conversation-1",
            "SIMPLE"
        ));
        assert!(!valid_conversation_turn_receipt(
            &receipt("UNKNOWN"),
            "conversation-1",
            "RICH"
        ));
        let mut leaked = receipt("OPEN");
        leaked["native_session_id"] = serde_json::json!("private-handle");
        assert!(!valid_conversation_turn_receipt(
            &leaked,
            "conversation-1",
            "RICH"
        ));
    }
}

#[cfg(test)]
mod native_permission_response_tests {
    use super::*;

    fn prompt() -> serde_json::Value {
        serde_json::json!({
            "sequence": 2,
            "prompt_token": "a".repeat(64),
            "state": "PENDING",
            "action": "writeFile",
            "explanation": "Update the selected file",
            "resource_count": 1,
            "resources": ["Resource 1"],
            "decision": null
        })
    }

    #[test]
    fn permission_snapshots_are_exact_scoped_bounded_and_private() {
        let exact = serde_json::json!({
            "workspace_id": "workspace-1",
            "conversation_id": "conversation-1",
            "turn_id": "turn-1",
            "retry_ordinal": 0,
            "sequence": 2,
            "items": [prompt()]
        });
        assert!(valid_conversation_permission_snapshot(
            &exact,
            "workspace-1",
            "conversation-1",
            "turn-1"
        ));
        let mut foreign = exact.clone();
        foreign["workspace_id"] = serde_json::json!("workspace-2");
        assert!(!valid_conversation_permission_snapshot(
            &foreign,
            "workspace-1",
            "conversation-1",
            "turn-1"
        ));
        let mut leaked = exact;
        leaked["items"][0]["native_session_id"] = serde_json::json!("private");
        assert!(!valid_conversation_permission_snapshot(
            &leaked,
            "workspace-1",
            "conversation-1",
            "turn-1"
        ));
    }

    #[test]
    fn workspace_permission_snapshot_and_reply_receipt_are_closed() {
        let token = "a".repeat(64);
        let snapshot = serde_json::json!({
            "workspace_id": "workspace-1",
            "items": [{
                "conversation_id": "conversation-1",
                "conversation_title": "Research",
                "turn_id": "turn-1",
                "retry_ordinal": 0,
                "sequence": 2,
                "prompt": prompt()
            }]
        });
        assert!(valid_workspace_permission_snapshot(
            &snapshot,
            "workspace-1"
        ));
        assert!(!valid_workspace_permission_snapshot(
            &snapshot,
            "workspace-2"
        ));
        let receipt = serde_json::json!({
            "prompt_token": token,
            "state": "ANSWERED",
            "decision": "ALLOW_ONCE",
            "sequence": 3
        });
        assert!(valid_native_permission_reply_receipt(&receipt, &token));
        assert!(!valid_native_permission_reply_receipt(
            &receipt,
            &"b".repeat(64)
        ));
        assert!(!valid_workspace_permission_snapshot(
            &serde_json::json!({
                "workspace_id": "workspace-1", "items": [], "native_session_id": "private"
            }),
            "workspace-1"
        ));
    }
}

#[cfg(test)]
mod conversation_list_limit_tests {
    use super::conversation_list_limit;

    #[test]
    fn uses_existing_default_and_accepts_bounded_owner_page_sizes() {
        assert_eq!(conversation_list_limit(None).unwrap(), 50);
        assert_eq!(conversation_list_limit(Some(1)).unwrap(), 1);
        assert_eq!(conversation_list_limit(Some(10)).unwrap(), 10);
        assert_eq!(conversation_list_limit(Some(100)).unwrap(), 100);
    }

    #[test]
    fn rejects_zero_and_overlarge_owner_page_sizes() {
        assert!(conversation_list_limit(Some(0)).is_err());
        assert!(conversation_list_limit(Some(101)).is_err());
    }
}
