#[cfg(test)]
mod tauri_ipc_parity_tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn collect_ts_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_ts_files(&path, out);
            } else if matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("ts" | "tsx")
            ) {
                out.push(path);
            }
        }
    }

    #[test]
    fn tauri_ipc_generate_handler_and_frontend_invokes_have_strict_parity() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let lib_src = fs::read_to_string(manifest_dir.join("src").join("lib.rs"))
            .expect("read src-tauri/src/lib.rs");
        let start = lib_src
            .find("tauri::generate_handler![")
            .expect("generate_handler! present");
        let after_start = &lib_src[start + "tauri::generate_handler![".len()..];
        let end = after_start.find(']').expect("generate_handler! closing bracket");
        let handler_block = &after_start[..end];

        let mut registered = BTreeSet::new();
        for line in handler_block.lines() {
            let trimmed = line.trim().trim_end_matches(',');
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            let cmd = trimmed.rsplit("::").next().unwrap_or(trimmed).trim();
            assert!(
                registered.insert(cmd.to_owned()),
                "duplicate Tauri command registered in generate_handler!: {cmd}"
            );
        }

        let mut fe_files = Vec::new();
        collect_ts_files(&manifest_dir.join("..").join("src"), &mut fe_files);
        let mut invoked = BTreeSet::new();
        for file in fe_files {
            let Ok(content) = fs::read_to_string(&file) else {
                continue;
            };
            let mut rest = content.as_str();
            while let Some(idx) = rest.find("invoke") {
                rest = &rest[idx + "invoke".len()..];
                let after = if rest.starts_with('<') {
                    match rest.find(">(") {
                        Some(pos) => &rest[pos + 2..],
                        None => continue,
                    }
                } else if let Some(stripped) = rest.strip_prefix('(') {
                    stripped
                } else {
                    continue;
                };
                let trimmed = after.trim_start();
                let quote = match trimmed.as_bytes().first().copied() {
                    Some(b'"') => '"',
                    Some(b'\'') => '\'',
                    _ => continue,
                };
                if let Some(end_q) = trimmed[1..].find(quote) {
                    let cmd = &trimmed[1..1 + end_q];
                    if !cmd.is_empty()
                        && cmd.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        invoked.insert(cmd.to_owned());
                    }
                }
            }
        }

        let missing_in_rust: Vec<_> = invoked.difference(&registered).cloned().collect();
        let dead_in_rust: Vec<_> = registered.difference(&invoked).cloned().collect();
        assert!(
            missing_in_rust.is_empty(),
            "Frontend invokes Tauri commands missing from generate_handler!: {missing_in_rust:?}"
        );
        assert!(
            dead_in_rust.is_empty(),
            "Dead Tauri commands registered in generate_handler! with no frontend caller: {dead_in_rust:?}"
        );
    }
}

#[cfg(test)]
mod runtime_status_bridge_tests {
    use super::RuntimeStatus;
    use serde_json::json;

    #[test]
    fn tauri_status_bridge_keeps_process_api_and_execution_readiness_distinct() {
        let status = RuntimeStatus {
            state: "DEGRADED".to_owned(),
            runtime_id: Some("runtime-1".to_owned()),
            local_incarnation_id: Some("incarnation-2".to_owned()),
            blockers: vec!["TASK_RECOVERY_UNAVAILABLE".to_owned()],
            last_shutdown_clean: Some(true),
            process_running: false,
            operator_ready: false,
            daemon_available: true,
            detail: Some("managed service is not verified".to_owned()),
        };

        let payload = serde_json::to_value(status).expect("serialize Tauri command result");
        assert_eq!(
            payload,
            json!({
                "state": "DEGRADED",
                "runtimeId": "runtime-1",
                "localIncarnationId": "incarnation-2",
                "blockers": ["TASK_RECOVERY_UNAVAILABLE"],
                "lastShutdownClean": true,
                "processRunning": false,
                "operatorReady": false,
                "daemonAvailable": true,
                "detail": "managed service is not verified"
            })
        );
    }
}

#[cfg(test)]
mod workspace_root_add_idempotency_tests {
    use super::derive_workspace_root_add_idempotency_key;

    #[test]
    fn selected_folder_scopes_the_native_idempotency_key_without_exposing_path_bytes() {
        let request_key = [7; 32];
        let same_retry = derive_workspace_root_add_idempotency_key(
            &request_key,
            "ui-request-seed",
            "workspace-1",
            7,
            "METADATA",
            "NONE",
            b"/private/projects/litecowork",
        );
        let exact_retry = derive_workspace_root_add_idempotency_key(
            &request_key,
            "ui-request-seed",
            "workspace-1",
            7,
            "METADATA",
            "NONE",
            b"/private/projects/litecowork",
        );
        let different_folder = derive_workspace_root_add_idempotency_key(
            &request_key,
            "ui-request-seed",
            "workspace-1",
            7,
            "METADATA",
            "NONE",
            b"/private/projects/other",
        );

        assert_eq!(same_retry, exact_retry);
        assert_ne!(same_retry, different_folder);
        assert_eq!(same_retry.len(), 64);
        assert!(!same_retry.contains("projects"));
        assert_ne!(
            same_retry,
            derive_workspace_root_add_idempotency_key(
                &[8; 32],
                "ui-request-seed",
                "workspace-1",
                7,
                "METADATA",
                "NONE",
                b"/private/projects/litecowork",
            )
        );
    }
}

#[cfg(test)]
mod workspace_instruction_request_tests {
    use super::validate_workspace_instruction_request;

    #[test]
    fn initial_instruction_revision_accepts_an_empty_parent_list() {
        assert!(
            validate_workspace_instruction_request(
                "workspace-1",
                &[],
                "resource-1",
                "revision-1",
                &format!("sha256:{}", "a".repeat(64)),
                "request-1",
            )
            .is_ok()
        );
    }

    #[test]
    fn instruction_request_rejects_zero_or_too_many_parent_revisions() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let too_many_parents = (1..=257).collect::<Vec<_>>();
        assert!(
            validate_workspace_instruction_request(
                "workspace-1",
                &[0],
                "resource-1",
                "revision-1",
                &digest,
                "request-1",
            )
            .is_err()
        );
        assert!(
            validate_workspace_instruction_request(
                "workspace-1",
                &too_many_parents,
                "resource-1",
                "revision-1",
                &digest,
                "request-1",
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod workspace_archive_request_tests {
    use super::{validate_workspace_archive_request, workspace_archive_blocker_summaries};
    use serde_json::json;

    #[test]
    fn archive_request_accepts_local_workspace_identifiers_and_keys() {
        assert!(validate_workspace_archive_request("workspace-1", "request-1").is_ok());
    }

    #[test]
    fn archive_request_rejects_empty_or_path_injected_values() {
        for workspace_id in [
            "",
            "workspace/other",
            "workspace?query",
            "workspace#fragment",
        ] {
            assert!(validate_workspace_archive_request(workspace_id, "request-1").is_err());
        }
        assert!(validate_workspace_archive_request("workspace-1", "").is_err());
        assert!(validate_workspace_archive_request("workspace-1", "key\nvalue").is_err());
    }

    #[test]
    fn archive_blockers_show_only_known_kinds_and_safe_counts() {
        let details = json!({
            "blockers": [
                {"kind": "ACTIVE_AUTOMATION_TRIGGERS", "count": 2},
                {"kind": "PRIVATE_PROVIDER_STATE", "count": 1, "path": "/private/input"},
                {"kind": "ACTIVE_CHANNEL_HOSTS", "count": "unknown"}
            ]
        });
        assert_eq!(
            workspace_archive_blocker_summaries(Some(&details)),
            vec!["active Automation triggers: 2".to_owned()]
        );
        assert!(workspace_archive_blocker_summaries(None).is_empty());
    }
}

#[cfg(test)]
mod workspace_policy_request_tests {
    use super::{operator_error_code, validate_workspace_policy_request};

    #[test]
    fn policy_request_accepts_contract_values_supported_by_the_desktop() {
        for policy in [
            "LOCAL_ONLY",
            "METADATA_ONLY",
            "ACTIVE_TASK_INPUTS",
            "FULL_WORKSPACE",
        ] {
            assert!(validate_workspace_policy_request("workspace-1", policy, "request-1").is_ok());
        }
    }

    #[test]
    fn policy_request_rejects_misspelled_and_unavailable_values() {
        for policy in ["ACTIVE_TASKS", "SELECTED_FOLDERS"] {
            assert!(validate_workspace_policy_request("workspace-1", policy, "request-1").is_err());
        }
    }

    #[test]
    fn operator_error_code_projects_only_a_safe_canonical_code() {
        assert_eq!(
            operator_error_code(
                "Workspace changed [STALE_WORKSPACE_VERSION; retryable=false; reference=abc]"
            ),
            Some("STALE_WORKSPACE_VERSION")
        );
        assert_eq!(
            operator_error_code("Workspace changed [bad code; retryable=false]"),
            None
        );
        assert_eq!(operator_error_code("[STALE_WORKSPACE_VERSION]"), None);
        assert_eq!(operator_error_code("request failed"), None);
    }
}

#[cfg(test)]
mod bounded_json_tests {
    use super::bounded_json_bytes;

    #[test]
    fn json_serialization_stops_at_the_configured_limit() {
        assert_eq!(bounded_json_bytes(&"abc", 5).unwrap(), br#""abc""#);
        assert!(bounded_json_bytes(&"abcd", 5).is_err());
    }
}

#[cfg(all(test, any(unix, windows)))]
mod presentation_stream_subscription_tests {
    use super::{LocalPresentationStreamTarget, local_presentation_stream_subscription};
    use serde_json::json;

    #[test]
    fn conversation_subscription_preserves_its_closed_filter_and_omits_empty_cursor() {
        assert_eq!(
            local_presentation_stream_subscription(
                "workspace-1",
                &LocalPresentationStreamTarget::Conversation("conversation-1".to_owned()),
                None,
            ),
            json!({
                "workspace_id": "workspace-1",
                "conversation_ids": ["conversation-1"],
                "projection_types": ["conversation_presentation"]
            })
        );
    }

    #[test]
    fn task_subscription_uses_task_filter_and_resumes_only_with_opaque_cursor() {
        assert_eq!(
            local_presentation_stream_subscription(
                "workspace-1",
                &LocalPresentationStreamTarget::Task("task-1".to_owned()),
                Some("opaque-cursor"),
            ),
            json!({
                "workspace_id": "workspace-1",
                "task_ids": ["task-1"],
                "projection_types": ["task_presentation"],
                "resume_cursor": "opaque-cursor"
            })
        );
    }

    #[test]
    fn runtime_inventory_subscription_uses_one_runtime_filter() {
        assert_eq!(
            local_presentation_stream_subscription(
                "workspace-1",
                &LocalPresentationStreamTarget::RuntimeInventory("runtime-1".to_owned()),
                None,
            ),
            json!({
                "workspace_id": "workspace-1",
                "runtime_ids": ["runtime-1"],
                "projection_types": ["runtime_inventory"]
            })
        );
    }
}

#[cfg(all(test, any(unix, windows)))]
mod stream_setup_cancellation_tests {
    use super::{CancelledOperation, run_until_cancelled};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::sync::oneshot;

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn cancellation_before_setup_does_not_start_a_later_stage() {
        let (sender, mut cancel) = oneshot::channel();
        sender.send(()).unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let operation_started = Arc::clone(&started);
        let result = run_until_cancelled(&mut cancel, async move {
            operation_started.store(true, Ordering::SeqCst);
            Ok::<_, ()>(())
        })
        .await;
        assert!(matches!(result, CancelledOperation::Cancelled));
        assert!(!started.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cancellation_drops_an_in_flight_setup_future_and_its_connection() {
        let (sender, mut cancel) = oneshot::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let operation_dropped = Arc::clone(&dropped);
        let (started_sender, started_receiver) = oneshot::channel();
        let operation = async move {
            let _connection = DropFlag(operation_dropped);
            let _ = started_sender.send(());
            std::future::pending::<()>().await;
            Ok::<_, ()>(())
        };
        let task = tokio::spawn(async move { run_until_cancelled(&mut cancel, operation).await });
        started_receiver.await.unwrap();
        sender.send(()).unwrap();
        assert!(matches!(task.await.unwrap(), CancelledOperation::Cancelled));
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn cancellation_while_waiting_for_frame_ack_stops_before_the_next_read() {
        let (cancel_sender, mut cancel) = oneshot::channel();
        let (ack_sender, ack_receiver) = oneshot::channel::<()>();
        let (waiting_sender, waiting_receiver) = oneshot::channel();
        let next_read_started = Arc::new(AtomicBool::new(false));
        let next_read_flag = Arc::clone(&next_read_started);
        let task = tokio::spawn(async move {
            let ack_wait = async move {
                let _ = waiting_sender.send(());
                ack_receiver.await
            };
            match run_until_cancelled(&mut cancel, ack_wait).await {
                CancelledOperation::Cancelled => return,
                CancelledOperation::Completed(_) => {}
            }
            let _ = run_until_cancelled(&mut cancel, async move {
                next_read_flag.store(true, Ordering::SeqCst);
            })
            .await;
        });

        waiting_receiver.await.expect("frame ack wait has started");
        cancel_sender
            .send(())
            .expect("stream is waiting for frame credit");
        task.await.expect("cancelled stream completes promptly");
        drop(ack_sender);
        assert!(!next_read_started.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod resource_search_provenance_tests {
    use super::{
        MAX_INDEXED_RESOURCE_BYTES, ResourceSearchPageWire, ResourceSearchRefWire,
        ResourceSearchResultWire, ResourceTextMatchWire, map_resource_search_page,
    };

    fn span(term: &str, start: u64, end: u64) -> ResourceTextMatchWire {
        ResourceTextMatchWire {
            term: term.to_owned(),
            start_utf8_byte: start,
            end_utf8_byte_exclusive: end,
        }
    }

    fn result(source_matches: Vec<ResourceTextMatchWire>) -> ResourceSearchResultWire {
        ResourceSearchResultWire {
            resource_ref: ResourceSearchRefWire {
                workspace_id: "workspace-1".to_owned(),
                resource_id: "resource-1".to_owned(),
                revision_id: Some("revision-4".to_owned()),
            },
            source_content_digest: format!("sha256:{}", "a".repeat(64)),
            source_matches,
            display_name: "notes.md".to_owned(),
            freshness: "CURRENT".to_owned(),
            match_reasons: vec!["CONTENT_INDEXED".to_owned()],
            snippet: Some("mutex and threads".to_owned()),
        }
    }

    fn page(mode: &str, item: ResourceSearchResultWire) -> ResourceSearchPageWire {
        ResourceSearchPageWire {
            items: vec![item],
            next_cursor: None,
            mode: mode.to_owned(),
            content_scan: None,
        }
    }

    #[test]
    fn indexed_search_preserves_digest_and_validated_source_matches() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let view = map_resource_search_page(
            "workspace-1",
            "INDEXED_CONTENT",
            "mutex THREADS",
            page(
                "INDEXED_CONTENT",
                result(vec![span("mutex", 8, 13), span("threads", 18, 25)]),
            ),
        )
        .expect("valid indexed result");

        assert_eq!(view.items[0].resource_revision_id, "revision-4");
        assert_eq!(view.items[0].source_content_digest, digest);
        assert_eq!(view.items[0].source_matches.len(), 2);
        assert_eq!(view.items[0].source_matches[1].end_utf8_byte_exclusive, 25);
        let serialized = serde_json::to_value(&view).expect("serialize Tauri view");
        assert_eq!(
            serialized["items"][0]["sourceContentDigest"],
            view.items[0].source_content_digest
        );
        assert_eq!(
            serialized["items"][0]["sourceMatches"][0]["startUtf8Byte"],
            8
        );
    }

    #[test]
    fn metadata_and_on_demand_results_keep_an_empty_match_list() {
        for mode in ["METADATA", "ON_DEMAND_CONTENT"] {
            let mut item = result(Vec::new());
            item.match_reasons = vec!["NAME".to_owned()];
            let view = map_resource_search_page("workspace-1", mode, "notes", page(mode, item))
                .expect("non-indexed search remains usable");
            assert!(view.items[0].source_matches.is_empty());
        }
    }

    #[test]
    fn malformed_digest_unpinned_or_cross_workspace_result_is_rejected() {
        let mut item = result(Vec::new());
        item.source_content_digest = "sha256:ABC".to_owned();
        assert!(
            map_resource_search_page("workspace-1", "METADATA", "", page("METADATA", item))
                .is_err()
        );

        let mut item = result(Vec::new());
        item.resource_ref.revision_id = None;
        assert!(
            map_resource_search_page("workspace-1", "METADATA", "", page("METADATA", item))
                .is_err()
        );

        let mut item = result(Vec::new());
        item.resource_ref.workspace_id = "workspace-other".to_owned();
        assert!(
            map_resource_search_page("workspace-1", "METADATA", "", page("METADATA", item))
                .is_err()
        );
    }

    #[test]
    fn duplicate_invalid_overlapping_and_out_of_bounds_spans_are_rejected() {
        for spans in [
            vec![span("mutex", 1, 4), span("mutex", 8, 11)],
            vec![span("Mutex", 1, 6), span("threads", 8, 15)],
            vec![span("mutex", 1, 1), span("threads", 8, 15)],
            vec![span("mutex", 1, 6), span("threads", 5, 12)],
            vec![
                span("mutex", 1, 6),
                span("threads", 8, MAX_INDEXED_RESOURCE_BYTES + 1),
            ],
        ] {
            let mut item = result(spans);
            item.match_reasons = vec!["CONTENT_INDEXED".to_owned()];
            assert!(
                map_resource_search_page(
                    "workspace-1",
                    "INDEXED_CONTENT",
                    "mutex threads",
                    page("INDEXED_CONTENT", item),
                )
                .is_err()
            );
        }
    }

    #[test]
    fn indexed_spans_must_match_the_query_and_mode_must_match_response() {
        let item = result(vec![span("mutex", 8, 13)]);
        assert!(
            map_resource_search_page(
                "workspace-1",
                "INDEXED_CONTENT",
                "mutex threads",
                page("INDEXED_CONTENT", item),
            )
            .is_err()
        );

        let item = result(vec![span("mutex", 8, 13)]);
        assert!(
            map_resource_search_page(
                "workspace-1",
                "METADATA",
                "mutex",
                page("INDEXED_CONTENT", item),
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod resource_preview_provenance_tests {
    use super::verify_resource_preview_bytes;
    use sha2::{Digest, Sha256};

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    #[test]
    fn verified_preview_requires_exact_revision_and_content_digest() {
        let bytes = "hello 🌍".as_bytes().to_vec();
        let content_digest = digest(&bytes);
        let preview = verify_resource_preview_bytes(
            bytes.clone(),
            Some("revision-7"),
            "revision-7",
            &content_digest,
        )
        .expect("matching exact revision and bytes");
        assert_eq!(preview.text, "hello 🌍");
        assert_eq!(preview.resource_revision_id, "revision-7");
        assert_eq!(preview.content_digest, content_digest);

        assert!(
            verify_resource_preview_bytes(
                bytes.clone(),
                Some("revision-8"),
                "revision-7",
                &content_digest,
            )
            .is_err()
        );
        assert!(
            verify_resource_preview_bytes(
                bytes,
                Some("revision-7"),
                "revision-7",
                &format!("sha256:{}", "a".repeat(64)),
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod task_planning_readiness_tests {
    use super::{
        TaskPlanningReadinessView, TaskPlanningReadinessWire,
        validate_task_planning_readiness_identity,
    };
    use serde_json::json;

    fn valid_wire() -> serde_json::Value {
        json!({
            "task_id": "task-1",
            "task_version": 3,
            "task_spec_revision": 2,
            "task_status": "READY",
            "observed_at": "2026-10-09T00:00:00Z",
            "dispatch_available": false,
            "planning_started": false,
            "agent_session_started": false,
            "plan_created": false,
            "blockers": ["TASK_ISOLATION_UNAVAILABLE"]
        })
    }

    fn parse(value: serde_json::Value) -> Result<TaskPlanningReadinessView, String> {
        let wire: TaskPlanningReadinessWire =
            serde_json::from_value(value).map_err(|_| "wire decode failed".to_owned())?;
        TaskPlanningReadinessView::try_from(wire)
    }

    #[test]
    fn accepts_a_read_only_blocked_readiness_projection() {
        let view = parse(valid_wire()).expect("valid read-only projection");
        assert_eq!(view.task_id, "task-1");
        assert_eq!(view.task_version, 3);
        assert_eq!(view.blockers.len(), 1);
        assert!(!view.dispatch_available);
        assert!(!view.planning_started);
        assert!(!view.agent_session_started);
        assert!(!view.plan_created);
    }

    #[test]
    fn rejects_unknown_fields_and_unknown_blockers() {
        let mut extra_field = valid_wire();
        extra_field["future_authority"] = json!(true);
        assert!(parse(extra_field).is_err());

        let mut unknown_blocker = valid_wire();
        unknown_blocker["blockers"] = json!(["SOMETHING_NEW"]);
        assert!(parse(unknown_blocker).is_err());
    }

    #[test]
    fn rejects_duplicate_blockers_and_any_dispatch_claim() {
        let mut duplicate = valid_wire();
        duplicate["blockers"] = json!(["TASK_ISOLATION_UNAVAILABLE", "TASK_ISOLATION_UNAVAILABLE"]);
        assert!(parse(duplicate).is_err());

        for field in [
            "dispatch_available",
            "planning_started",
            "agent_session_started",
            "plan_created",
        ] {
            let mut claims_execution = valid_wire();
            claims_execution[field] = json!(true);
            assert!(parse(claims_execution).is_err(), "accepted {field}=true");
        }
    }

    #[test]
    fn rejects_a_projection_for_another_task_or_version() {
        let view = parse(valid_wire()).expect("valid read-only projection");
        assert!(validate_task_planning_readiness_identity(view.clone(), "task-2", 3).is_err());
        assert!(validate_task_planning_readiness_identity(view.clone(), "task-1", 4).is_err());
        assert!(validate_task_planning_readiness_identity(view, "task-1", 3).is_ok());
    }
}

#[cfg(test)]
mod idempotency_key_validation_tests {
    use super::valid_idempotency_key;

    #[test]
    fn accepts_printable_ascii_keys_through_the_shared_200_byte_limit() {
        assert!(valid_idempotency_key("!"));
        assert!(valid_idempotency_key(&"a".repeat(128)));
        assert!(valid_idempotency_key(&"~".repeat(200)));
    }

    #[test]
    fn rejects_empty_oversized_or_non_graphic_keys() {
        for invalid in ["", &"a".repeat(201), "has space", "line\nbreak", "café"] {
            assert!(!valid_idempotency_key(invalid), "accepted {invalid:?}");
        }
    }
}

#[cfg(test)]
mod agent_binding_enable_command_tests {
    use super::agent_binding_enable_command_plan;

    fn header<'a>(headers: &'a [operator_ipc::LogicalHeader], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }

    #[test]
    fn descriptor_backed_enable_forwards_workspace_cas_idempotency_and_revision() {
        let (path, headers) = agent_binding_enable_command_plan(
            "workspace-1",
            "binding-7",
            12,
            "request-9",
            Some(&format!("sha256:{}", "a".repeat(64))),
        )
        .expect("valid enable command plan");

        assert_eq!(path, "/v1/agent-bindings/binding-7/enable");
        assert_eq!(header(&headers, "X-Workspace-ID"), Some("workspace-1"));
        assert_eq!(header(&headers, "If-Match"), Some("12"));
        assert_eq!(header(&headers, "Idempotency-Key"), Some("request-9"));
        assert_eq!(
            header(&headers, "X-Agent-Descriptor-Revision"),
            Some(format!("sha256:{}", "a".repeat(64)).as_str())
        );
        assert_eq!(
            headers.len(),
            4,
            "the enable request has no extra authority headers"
        );
    }

    #[test]
    fn moduleless_enable_omits_the_optional_descriptor_revision_header() {
        let (_, headers) =
            agent_binding_enable_command_plan("workspace-1", "binding-7", 12, "request-9", None)
                .expect("valid legacy enable command plan");

        assert_eq!(headers.len(), 3);
        assert_eq!(header(&headers, "X-Agent-Descriptor-Revision"), None);
    }

    #[test]
    fn enable_command_rejects_invalid_descriptor_revision_before_dispatch() {
        for revision in [
            "sha256:short",
            &format!("sha256:{}", "g".repeat(64)),
            &format!("SHA256:{}", "a".repeat(64)),
        ] {
            assert!(
                agent_binding_enable_command_plan(
                    "workspace-1",
                    "binding-7",
                    12,
                    "request-9",
                    Some(revision),
                )
                .is_err(),
                "accepted descriptor revision {revision:?}"
            );
        }
    }

    #[test]
    fn enable_command_rejects_binding_ids_that_escape_the_route_segment() {
        assert!(
            agent_binding_enable_command_plan(
                "workspace-1",
                "binding/other",
                12,
                "request-9",
                None,
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod task_delegation_snapshot_projection_tests {
    use super::{
        TaskDetailView, TaskSpecHistoryRevisionView, TaskSpecHistoryRevisionWire,
        TaskSpecRevisionReceiptView, TaskViewWire,
    };
    use serde_json::{Value, json};

    fn snapshot() -> storage_core::ResolvedDelegationPolicySnapshot {
        serde_json::from_value(json!({
            "source": "WORKSPACE_DEFAULT",
            "workspace_settings_revision": 5,
            "coworker_id": "coworker-1",
            "coworker_revision": 2,
            "strategy": "BALANCED",
            "native_child_model_policy": "AGENT_DEFAULT",
            "worker_profiles": [{
                "profile_id": "reviewer",
                "revision": 3,
                "worker_model_selection_policy": "PROFILE_CONFIGURED"
            }],
            "resolved_at": "2026-10-21T10:00:00.000000000Z"
        }))
        .unwrap()
    }

    #[test]
    fn current_task_history_and_revision_receipt_preserve_the_same_snapshot() {
        let expected = snapshot();
        let expected_value = serde_json::to_value(&expected).unwrap();
        let task: TaskViewWire = serde_json::from_value(json!({
            "task": {
                "task_id": "task-1",
                "workspace_id": "workspace-1",
                "origin_coworker_id": "coworker-1",
                "origin_coworker_revision": 2,
                "current_spec_revision": 1,
                "current_plan_revision": null,
                "status": "READY",
                "version": 1,
                "created_at": "2026-10-21T10:00:00Z",
                "updated_at": "2026-10-21T10:00:00Z"
            },
            "current_spec_revision": {
                "task_id": "task-1",
                "revision": 1,
                "objective": "Review the change",
                "input_refs": [],
                "delegation_policy_snapshot": expected
            }
        }))
        .unwrap();
        let task_view = serde_json::to_value(TaskDetailView::from(task)).unwrap();
        assert_eq!(task_view["delegationPolicySnapshot"], expected_value);

        let history: TaskSpecHistoryRevisionWire = serde_json::from_value(json!({
            "task_id": "task-1",
            "workspace_id": "workspace-1",
            "revision": 1,
            "parent_revisions": [],
            "objective": "Review the change",
            "authored_by": {"principal_id": "owner-local", "kind": "USER"},
            "created_at": "2026-10-21T10:00:00Z",
            "delegation_policy_snapshot": expected
        }))
        .unwrap();
        let history_view = TaskSpecHistoryRevisionView::from_wire(history, "workspace-1".into());
        let history_value = serde_json::to_value(history_view).unwrap();
        assert_eq!(history_value["delegationPolicySnapshot"], expected_value);

        let receipt = TaskSpecRevisionReceiptView {
            task_id: "task-1".into(),
            revision: 2,
            objective: "Updated objective".into(),
            delegation_policy_snapshot: Some(expected.clone()),
        };
        let receipt_value: Value = serde_json::to_value(receipt).unwrap();
        assert_eq!(receipt_value["delegationPolicySnapshot"], expected_value);
    }

    #[test]
    fn missing_legacy_snapshot_survives_task_projection_as_null() {
        let task: TaskViewWire = serde_json::from_value(json!({
            "task": {
                "task_id": "legacy-task",
                "workspace_id": "workspace-1",
                "origin_coworker_id": null,
                "origin_coworker_revision": null,
                "current_spec_revision": 1,
                "current_plan_revision": null,
                "status": "READY",
                "version": 1,
                "created_at": "2026-10-21T10:00:00Z",
                "updated_at": "2026-10-21T10:00:00Z"
            },
            "current_spec_revision": {
                "task_id": "legacy-task",
                "revision": 1,
                "objective": "Legacy task",
                "input_refs": [],
                "delegation_policy_snapshot": null
            }
        }))
        .unwrap();
        let task_view = serde_json::to_value(TaskDetailView::from(task)).unwrap();
        assert!(task_view["delegationPolicySnapshot"].is_null());
    }
}

#[cfg(test)]
mod task_create_request_payload_tests {
    use super::{PinnedResourceRefInput, task_create_request_payload};
    use serde_json::json;

    #[test]
    fn promotion_request_preserves_the_exact_ordered_source_pair() {
        let refs = vec!["message-user".to_owned(), "message-agent".to_owned()];
        let value = task_create_request_payload(
            "workspace-1",
            Some("conversation-1"),
            &refs,
            "Summarize this",
            &[],
            "binding-1",
            None,
            None,
        );

        assert_eq!(value["conversation_id"], "conversation-1");
        assert_eq!(
            value["source_message_refs"],
            json!(["message-user", "message-agent"])
        );
    }

    #[test]
    fn standalone_request_has_no_conversation_source_pair() {
        let value = task_create_request_payload(
            "workspace-1",
            None,
            &[],
            "Write a report",
            &[PinnedResourceRefInput {
                workspace_id: "workspace-1".into(),
                resource_id: "resource-1".into(),
                revision_id: "revision-1".into(),
            }],
            "binding-1",
            None,
            None,
        );

        assert!(value["conversation_id"].is_null());
        assert_eq!(value["source_message_refs"], json!([]));
        assert_eq!(value["input_refs"][0]["revision_id"], "revision-1");
    }
}

#[cfg(test)]
mod system_tray_tests {
    use super::{
        TRAY_ID, TRAY_MAIN_WINDOW_LABEL, TRAY_MENU_NEW_CHAT_ID, TRAY_MENU_QUIT_ID,
        TRAY_MENU_SHOW_ID, TRAY_NEW_CHAT_EVENT, TRAY_TOOLTIP, TrayLeftClickAction, TrayMenuAction,
        resolve_tray_left_click_action, resolve_tray_menu_action,
    };

    #[test]
    fn tray_menu_constants_are_distinct_and_resolve_to_expected_actions() {
        assert_eq!(TRAY_ID, "litecowork-tray");
        assert_eq!(TRAY_TOOLTIP, "LiteCowork");
        assert_eq!(TRAY_MAIN_WINDOW_LABEL, "main");
        assert_eq!(TRAY_NEW_CHAT_EVENT, "litecowork://tray-new-chat");

        assert_ne!(TRAY_MENU_SHOW_ID, TRAY_MENU_NEW_CHAT_ID);
        assert_ne!(TRAY_MENU_SHOW_ID, TRAY_MENU_QUIT_ID);
        assert_ne!(TRAY_MENU_NEW_CHAT_ID, TRAY_MENU_QUIT_ID);

        assert_eq!(
            resolve_tray_menu_action(TRAY_MENU_SHOW_ID),
            Some(TrayMenuAction::ShowMain)
        );
        assert_eq!(
            resolve_tray_menu_action(TRAY_MENU_NEW_CHAT_ID),
            Some(TrayMenuAction::NewChat)
        );
        assert_eq!(
            resolve_tray_menu_action(TRAY_MENU_QUIT_ID),
            Some(TrayMenuAction::Quit)
        );
        assert_eq!(resolve_tray_menu_action("unknown_item"), None);
    }

    #[test]
    fn tray_left_click_restores_unless_visible_unminimized_and_focused() {
        assert_eq!(
            resolve_tray_left_click_action(true, false, true),
            TrayLeftClickAction::Hide
        );
        assert_eq!(
            resolve_tray_left_click_action(false, false, false),
            TrayLeftClickAction::RestoreAndFocus
        );
        assert_eq!(
            resolve_tray_left_click_action(true, true, false),
            TrayLeftClickAction::RestoreAndFocus
        );
        assert_eq!(
            resolve_tray_left_click_action(true, false, false),
            TrayLeftClickAction::RestoreAndFocus
        );
        assert_eq!(
            resolve_tray_left_click_action(true, true, true),
            TrayLeftClickAction::RestoreAndFocus
        );
    }
}
