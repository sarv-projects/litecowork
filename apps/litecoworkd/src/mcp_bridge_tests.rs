#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn mcp_bridge_initialize_and_lists_all_18_permanent_gateway_tools() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            "\n"
        );
        let mut output = Vec::new();
        server
            .serve_stdio(Cursor::new(input.as_bytes()), &mut output)
            .expect("serve stdio");
        let lines: Vec<Value> = String::from_utf8(output)
            .expect("utf8")
            .lines()
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect();
        assert_eq!(lines.len(), 3, "notification must not emit a response");
        assert_eq!(lines[0]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], SERVER_NAME);
        assert_eq!(lines[1]["id"], 2);

        let tools = lines[2]["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 18);
        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().expect("tool name"))
            .collect();
        assert_eq!(names, PERMANENT_GATEWAY_TOOLS.to_vec());
        for tool in tools {
            assert_eq!(tool["inputSchema"]["additionalProperties"], json!(false));
        }
    }

    #[test]
    fn mcp_bridge_agents_search_returns_conformance_matrix_and_mutations_fail_closed() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());

        let agents = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(false));
        let listed = agents["result"]["structuredContent"]["agents"]
            .as_array()
            .expect("agents list");
        assert!(!listed.is_empty());
        assert!(listed.iter().any(|row| {
            row["registry_agent_id"] == "opencode" && row["production_dispatchable"] == json!(true)
        }));

        let invoke = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"litecowork.capabilities.invoke","arguments":{"activation_id":"act-1","operation":"write"}}}"#,
            )
            .expect("response");
        assert_eq!(invoke["result"]["isError"], json!(true));
        assert_eq!(
            invoke["result"]["structuredContent"]["code"],
            "CAPABILITY_GRANT_REQUIRED"
        );
        assert_eq!(
            invoke["result"]["structuredContent"]["disposition"],
            "NO_EFFECT"
        );

        let finish = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"litecowork.task.finish","arguments":{"task_id":"t-1","summary":"done"}}}"#,
            )
            .expect("response");
        assert_eq!(finish["result"]["isError"], json!(true));
        assert_eq!(
            finish["result"]["structuredContent"]["code"],
            "VERIFICATION_REQUIRED"
        );
    }

    #[test]
    fn mcp_bridge_user_ask_blocks_credentials_and_approvals() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());

        let cred = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"litecowork.user.ask","arguments":{"kind":"QUESTION","prompt":"Please enter your API_KEY","fields":[{"name":"api_key"}]}}}"#,
            )
            .expect("response");
        assert_eq!(cred["result"]["isError"], json!(true));
        assert_eq!(
            cred["result"]["structuredContent"]["code"],
            "SENSITIVE_INPUT_UNSUPPORTED"
        );

        let approval = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"litecowork.user.ask","arguments":{"kind":"APPROVAL","prompt":"Approve this"}}}"#,
            )
            .expect("response");
        assert_eq!(approval["result"]["isError"], json!(true));
        assert_eq!(
            approval["result"]["structuredContent"]["code"],
            "INVALID_ARGUMENT"
        );
    }

    #[test]
    fn mcp_bridge_oversized_frame_fails_closed() {
        let mut server = McpBridgeServer::new(BridgeConfig::default());
        let huge = format!("{}\n", "x".repeat(MAX_MCP_LINE_BYTES + 16));
        let mut output = Vec::new();
        server
            .serve_stdio(Cursor::new(huge.as_bytes()), &mut output)
            .expect("serve oversized");
        let resp: Value = serde_json::from_slice(&output).expect("error json");
        assert_eq!(resp["error"]["code"], -32600);
    }

    #[test]
    fn mcp_server_attachment_formats_acp_descriptor() {
        let attachment = McpServerAttachment::litecowork_bridge(
            Path::new("/usr/local/bin/litecoworkd"),
            Some(Path::new("/var/lib/litecowork")),
            Some("ws-1"),
            None,
            BridgeScope::Conversation,
        );
        let value = attachment.to_acp_value();
        assert_eq!(value["name"], SERVER_NAME);
        assert_eq!(value["command"], "/usr/local/bin/litecoworkd");
        assert_eq!(
            value["args"],
            json!([
                "mcp-bridge",
                "--scope",
                "conversation",
                "--data-dir",
                "/var/lib/litecowork",
                "--workspace-id",
                "ws-1"
            ])
        );
        assert_eq!(value["env"], json!([]));

        let opencode_json: Value =
            serde_json::from_str(&attachment.to_opencode_config_json()).expect("valid json");
        assert_eq!(opencode_json["mcp"][SERVER_NAME]["type"], "local");
        assert_eq!(opencode_json["mcp"][SERVER_NAME]["enabled"], json!(true));
        assert_eq!(
            opencode_json["mcp"][SERVER_NAME]["command"],
            json!([
                "/usr/local/bin/litecoworkd",
                "mcp-bridge",
                "--scope",
                "conversation",
                "--data-dir",
                "/var/lib/litecowork",
                "--workspace-id",
                "ws-1"
            ])
        );
    }

    fn create_test_ipc_dir() -> tempfile::TempDir {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir_in("/tmp").expect("tempdir in /tmp");
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                .expect("chmod 0700");
            dir
        }
        #[cfg(not(unix))]
        {
            tempfile::tempdir().expect("tempdir")
        }
    }

    #[cfg(any(windows, unix))]
    fn mock_operator_route(path_and_query: &str, workspace_header: Option<&str>) -> (u16, Value) {
        if workspace_header != Some("ws-live") {
            return (
                403,
                json!({ "code": "FORBIDDEN", "message": "unexpected workspace header" }),
            );
        }
        match path_and_query {
            "/v1/discover/search?limit=10&q=zip%20intake" => (
                200,
                json!({
                    "items": [{ "id": "cap-zip", "name": "ZIP Intake", "authoritative": false }],
                    "provider_status": { "package_service_qualified": false },
                    "capability_hosts": [{ "host_instance_id": "host-1", "active_activation_count": 1 }]
                }),
            ),
            "/v1/discover/items/cap-zip" => (
                200,
                json!({ "id": "cap-zip", "name": "ZIP Intake", "operations": ["preview"] }),
            ),
            "/v1/operator/readiness" => (
                200,
                json!({ "operator_state": "SERVING", "runtime_id": "rt-local-1" }),
            ),
            "/v1/runtimes/rt-local-1/capability-hosts?limit=50" => (
                200,
                json!({
                    "items": [
                        { "host_instance_id": "host-active", "active_activation_count": 2, "health": "HEALTHY" },
                        { "host_instance_id": "host-idle", "active_activation_count": 0, "health": "HEALTHY" }
                    ]
                }),
            ),
            "/v1/skills?limit=20" => (
                200,
                json!({
                    "items": [
                        { "skill_id": "sk-1", "name": "SQL Audit", "status": "ACTIVE" },
                        { "skill_id": "sk-2", "name": "CSV Summary", "status": "DRAFT" }
                    ]
                }),
            ),
            "/v1/agent-bindings" => (
                200,
                json!({
                    "items": [
                        { "binding_id": "bind-1", "provider_key": "opencode", "status": "ACTIVE" },
                        { "binding_id": "bind-2", "provider_key": "codex", "status": "ACTIVE" }
                    ]
                }),
            ),
            "/v1/tasks/task-42" => (
                200,
                json!({ "task_id": "task-42", "status": "RUNNING", "objective": "Audit IPC" }),
            ),
            "/v1/tasks/task-42/attempts" => (
                200,
                json!({
                    "items": [
                        { "attempt_id": "att-7", "status": "RUNNING", "step_id": "step-1" }
                    ]
                }),
            ),
            "/v1/artifacts/art-9" => (
                200,
                json!({ "artifact_id": "art-9", "title": "Audit Report", "current_version": 2 }),
            ),
            _ => (
                404,
                json!({ "code": "NOT_FOUND", "message": format!("unmatched route: {path_and_query}") }),
            ),
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn mcp_bridge_ipc_serves_live_read_only_tools_and_keeps_writes_fail_closed() {
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let dir = create_test_ipc_dir();
        let data_dir = dir.path().to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = Arc::clone(&shutdown);

        let server_dir = data_dir.clone();
        let server_thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("test tokio runtime");
            rt.block_on(async move {
                let budget = InFlightBodyBudget::new(BRIDGE_IPC_BODY_BUDGET_BYTES).expect("budget");
                #[cfg(windows)]
                let listener = operator_ipc::windows::WindowsEndpoint::derive(&server_dir)
                    .expect("derive windows endpoint")
                    .bind()
                    .expect("bind windows endpoint");
                #[cfg(unix)]
                let listener = operator_ipc::unix::UnixEndpoint::derive(&server_dir)
                    .expect("derive unix endpoint")
                    .bind()
                    .expect("bind unix endpoint");
                #[cfg(unix)]
                let expected_uid = rustix::process::geteuid().as_raw();

                ready_tx.send(()).expect("signal ready");

                while !server_shutdown.load(Ordering::Acquire) {
                    #[cfg(windows)]
                    let accept_fut = listener.accept();
                    #[cfg(unix)]
                    let accept_fut = listener.accept(|peer| peer.uid == expected_uid);

                    let conn_res = match tokio::time::timeout(Duration::from_millis(50), accept_fut)
                        .await
                    {
                        Ok(res) => res,
                        Err(_) => continue,
                    };
                    let mut conn = match conn_res {
                        Ok(c) => c,
                        Err(_) => continue,
                    };
                    let req = conn.read_request(&budget).await.expect("read request");
                    assert_eq!(req.header.method, "GET");
                    let ws = req
                        .header
                        .headers
                        .iter()
                        .find(|h| h.name.eq_ignore_ascii_case("x-workspace-id"))
                        .map(|h| h.value.as_str());
                    let (status, payload) = mock_operator_route(&req.header.path_and_query, ws);
                    let body = serde_json::to_vec(&payload).expect("serialize response");
                    let resp_header = operator_ipc::ResponseHeader {
                        protocol_version: PROTOCOL_VERSION,
                        request_id: req.header.request_id.clone(),
                        status,
                        headers: vec![LogicalHeader {
                            name: "content-type".to_owned(),
                            value: "application/json".to_owned(),
                        }],
                        body_length: body.len() as u64,
                    };
                    let resp_frame = operator_ipc::ResponseFrame::new(resp_header, body, &budget)
                        .expect("response frame");
                    conn.write_response(&resp_frame)
                        .await
                        .expect("write response");
                }
            });
        });

        ready_rx.recv().expect("listener ready");

        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(data_dir),
            workspace_id: Some("ws-live".to_owned()),
            task_id: Some("task-42".to_owned()),
            scope: BridgeScope::TaskPlanning,
        });

        // 1. capabilities.search
        let cap_search = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":101,"method":"tools/call","params":{"name":"litecowork.capabilities.search","arguments":{"query":"zip intake","limit":10}}}"#,
            )
            .expect("response");
        assert_eq!(cap_search["result"]["isError"], json!(false));
        assert_eq!(
            cap_search["result"]["structuredContent"]["source"],
            "operator_ipc"
        );
        assert_eq!(
            cap_search["result"]["structuredContent"]["items"][0]["id"],
            "cap-zip"
        );

        // 2. capabilities.describe
        let cap_desc = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":102,"method":"tools/call","params":{"name":"litecowork.capabilities.describe","arguments":{"capability_ref":"cap-zip"}}}"#,
            )
            .expect("response");
        assert_eq!(cap_desc["result"]["isError"], json!(false));
        assert_eq!(
            cap_desc["result"]["structuredContent"]["capability"]["operations"][0],
            "preview"
        );

        // 3. capabilities.list_active (filters hosts with active_activation_count > 0)
        let cap_active = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":103,"method":"tools/call","params":{"name":"litecowork.capabilities.list_active","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(cap_active["result"]["isError"], json!(false));
        assert_eq!(
            cap_active["result"]["structuredContent"]["runtime_id"],
            "rt-local-1"
        );
        let activations = cap_active["result"]["structuredContent"]["activations"]
            .as_array()
            .expect("activations array");
        assert_eq!(activations.len(), 1);
        assert_eq!(activations[0]["host_instance_id"], "host-active");

        // 4. skills.search (with client-side query filter)
        let skills = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":104,"method":"tools/call","params":{"name":"litecowork.skills.search","arguments":{"query":"sql"}}}"#,
            )
            .expect("response");
        assert_eq!(skills["result"]["isError"], json!(false));
        let skill_items = skills["result"]["structuredContent"]["items"]
            .as_array()
            .expect("skills items");
        assert_eq!(skill_items.len(), 1);
        assert_eq!(skill_items[0]["skill_id"], "sk-1");

        // 5. agents.search (conformance matrix + live workspace bindings)
        let agents = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":105,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{"provider_key":"opencode"}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(false));
        assert_eq!(
            agents["result"]["structuredContent"]["source"],
            "operator_ipc"
        );
        let bindings = agents["result"]["structuredContent"]["bindings"]
            .as_array()
            .expect("bindings");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0]["binding_id"], "bind-1");

        // 6. task.read
        let task = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":106,"method":"tools/call","params":{"name":"litecowork.task.read","arguments":{"task_id":"task-42"}}}"#,
            )
            .expect("response");
        assert_eq!(task["result"]["isError"], json!(false));
        assert_eq!(
            task["result"]["structuredContent"]["task"]["status"],
            "RUNNING"
        );

        // 7. agents.status
        let attempt = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":107,"method":"tools/call","params":{"name":"litecowork.agents.status","arguments":{"attempt_id":"att-7"}}}"#,
            )
            .expect("response");
        assert_eq!(attempt["result"]["isError"], json!(false));
        assert_eq!(
            attempt["result"]["structuredContent"]["attempt"]["attempt_id"],
            "att-7"
        );

        // 8. artifacts.read
        let artifact = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":108,"method":"tools/call","params":{"name":"litecowork.artifacts.read","arguments":{"artifact_id":"art-9"}}}"#,
            )
            .expect("response");
        assert_eq!(artifact["result"]["isError"], json!(false));
        assert_eq!(
            artifact["result"]["structuredContent"]["artifact"]["title"],
            "Audit Report"
        );

        // 9. Mutating / grant-gated tools MUST remain strictly fail-closed even when IPC is live.
        let write_calls = [
            (
                "litecowork.capabilities.activate",
                json!({"capability_ref": "cap-zip", "grant_id": "g-1"}),
                "CAPABILITY_GRANT_REQUIRED",
            ),
            (
                "litecowork.capabilities.invoke",
                json!({"activation_id": "act-1", "operation": "preview"}),
                "CAPABILITY_GRANT_REQUIRED",
            ),
            (
                "litecowork.skills.load",
                json!({"skill_ref": "sk-1"}),
                "SKILL_NOT_FOUND",
            ),
            (
                "litecowork.agents.delegate",
                json!({"task_id": "task-42", "step_id": "s-1", "agent_binding_id": "bind-1"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.agents.message",
                json!({"attempt_id": "att-7", "message": "continue"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.agents.cancel",
                json!({"attempt_id": "att-7"}),
                "DELEGATION_UNAVAILABLE",
            ),
            (
                "litecowork.task.update_plan",
                json!({"task_id": "task-42", "steps": []}),
                "PLAN_APPROVAL_REQUIRED",
            ),
            (
                "litecowork.task.finish",
                json!({"task_id": "task-42", "summary": "done"}),
                "VERIFICATION_REQUIRED",
            ),
            (
                "litecowork.artifacts.publish",
                json!({"title": "Doc", "media_type": "text/markdown"}),
                "ARTIFACT_GRANT_REQUIRED",
            ),
        ];
        for (idx, (tool, args, expected_code)) in write_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 200 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "{tool} must fail closed"
            );
            assert_eq!(resp["result"]["structuredContent"]["code"], *expected_code);
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }

        shutdown.store(true, Ordering::Release);
        server_thread.join().expect("server thread joined");
    }

    #[test]
    fn mcp_bridge_ipc_unavailable_fails_closed_without_effect() {
        let dir = create_test_ipc_dir();
        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(dir.path().to_path_buf()),
            workspace_id: Some("ws-offline".to_owned()),
            task_id: Some("task-1".to_owned()),
            scope: BridgeScope::Conversation,
        });

        let ipc_read_calls = [
            ("litecowork.capabilities.search", json!({})),
            ("litecowork.capabilities.list_active", json!({})),
            (
                "litecowork.capabilities.describe",
                json!({"capability_ref": "cap-1"}),
            ),
            ("litecowork.skills.search", json!({})),
            ("litecowork.task.read", json!({"task_id": "task-1"})),
            ("litecowork.artifacts.read", json!({"artifact_id": "art-1"})),
            ("litecowork.agents.status", json!({"attempt_id": "att-1"})),
        ];

        for (idx, (tool, args)) in ipc_read_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 300 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(
                resp["result"]["isError"],
                json!(true),
                "{tool} must fail closed when daemon is unavailable"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                "OPERATOR_UNAVAILABLE"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }

        // agents.search fails closed when bound to a workspace whose operator IPC is unavailable.
        let agents = bridge
            .handle_line(
                r#"{"jsonrpc":"2.0","id":350,"method":"tools/call","params":{"name":"litecowork.agents.search","arguments":{}}}"#,
            )
            .expect("response");
        assert_eq!(agents["result"]["isError"], json!(true));
        assert_eq!(
            agents["result"]["structuredContent"]["code"],
            "OPERATOR_UNAVAILABLE"
        );
        assert_eq!(
            agents["result"]["structuredContent"]["disposition"],
            "NO_EFFECT"
        );
    }

    #[test]
    fn mcp_bridge_rejects_path_traversal_and_invalid_arguments_before_ipc() {
        let dir = create_test_ipc_dir();
        let mut bridge = McpBridgeServer::new(BridgeConfig {
            data_dir: Some(dir.path().to_path_buf()),
            workspace_id: Some("ws-1".to_owned()),
            task_id: Some("task-1".to_owned()),
            scope: BridgeScope::Conversation,
        });

        let invalid_calls = [
            ("litecowork.task.read", json!({"task_id": "../secrets"})),
            ("litecowork.artifacts.read", json!({"artifact_id": "a/b"})),
            (
                "litecowork.capabilities.describe",
                json!({"capability_ref": "cap%2e%2e"}),
            ),
            ("litecowork.capabilities.search", json!({"limit": 999})),
            (
                "litecowork.skills.search",
                json!({"query": "x".repeat(300)}),
            ),
        ];
        for (idx, (tool, args)) in invalid_calls.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": 400 + idx,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = bridge.handle_line(&req.to_string()).expect("response");
            assert_eq!(resp["result"]["isError"], json!(true));
            assert_eq!(
                resp["result"]["structuredContent"]["code"],
                "INVALID_ARGUMENT"
            );
            assert_eq!(
                resp["result"]["structuredContent"]["disposition"],
                "NO_EFFECT"
            );
        }
    }
}
