impl McpBridgeServer {
    pub(crate) fn new(config: BridgeConfig) -> Self {
        let operator_transport = match (
            config.data_dir.as_ref(),
            config.workspace_id.as_deref().map(str::trim),
        ) {
            (Some(data_dir), Some(ws)) if !ws.is_empty() => {
                LocalOperatorIpcClient::new(data_dir.clone())
                    .ok()
                    .map(|client| Box::new(client) as Box<dyn OperatorTransport>)
            }
            _ => None,
        };
        Self {
            config,
            initialized: false,
            operator_transport,
        }
    }

    fn bound_operator(&self) -> Option<(&dyn OperatorTransport, &str)> {
        let transport = self.operator_transport.as_deref()?;
        let workspace_id = self.config.workspace_id.as_deref()?.trim();
        if workspace_id.is_empty() {
            return None;
        }
        Some((transport, workspace_id))
    }

    pub(crate) fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let message: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "Parse error" }
                }));
            }
        };
        let id = message.get("id").cloned();
        let method = match message.get("method").and_then(Value::as_str) {
            Some(method) => method,
            None => {
                return id.map(|req_id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32600, "message": "Invalid Request" }
                    })
                });
            }
        };
        let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

        // JSON-RPC notifications have no id and produce no response.
        let Some(req_id) = id else {
            if method == "notifications/initialized" {
                self.initialized = true;
            }
            return None;
        };

        match method {
            "initialize" => {
                self.initialized = true;
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": MCP_PROTOCOL_VERSION,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": SERVER_NAME,
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                }))
            }
            "ping" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            })),
            "tools/list" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": gateway_tool_definitions()
                }
            })),
            "tools/call" => {
                let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = self.dispatch_tool(tool_name, &args);
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": result
                }))
            }
            _ => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            })),
        }
    }

    fn dispatch_tool(&self, name: &str, args: &Value) -> Value {
        if !args.is_object() {
            return tool_failure(CapabilityFailure {
                code: "INVALID_ARGUMENT",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: "Tool arguments must be a JSON object".to_owned(),
            });
        }
        match name {
            "litecowork.capabilities.search" => self.handle_capabilities_search(args),
            "litecowork.capabilities.list_active" => self.handle_capabilities_list_active(),
            "litecowork.capabilities.describe" => self.handle_capabilities_describe(args),
            "litecowork.capabilities.activate" | "litecowork.capabilities.invoke" => {
                tool_failure(CapabilityFailure {
                    code: "CAPABILITY_GRANT_REQUIRED",
                    disposition: "NO_EFFECT",
                    recovery: "REQUEST_APPROVAL",
                    message: "Mediated capability activation/invocation requires an admitted CapabilityGrant and active Runtime lease"
                        .to_owned(),
                })
            }
            "litecowork.skills.search" => self.handle_skills_search(args),
            "litecowork.skills.load" => tool_failure(CapabilityFailure {
                code: "SKILL_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Requested skill reference is not digest-pinned in this session scope"
                    .to_owned(),
            }),
            "litecowork.agents.search" => self.handle_agents_search(args),
            "litecowork.agents.status" => self.handle_agents_status(args),
            "litecowork.agents.delegate"
            | "litecowork.agents.message"
            | "litecowork.agents.cancel" => tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Multi-agent delegation requires an admitted Task Attempt and authorized worker profile"
                    .to_owned(),
            }),
            "litecowork.task.read" => self.handle_task_read(args),
            "litecowork.task.update_plan" => tool_failure(CapabilityFailure {
                code: "PLAN_APPROVAL_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "REQUEST_APPROVAL",
                message: "Task plan revisions must be staged and accepted through the authenticated Operator review path"
                    .to_owned(),
            }),
            "litecowork.task.finish" => tool_failure(CapabilityFailure {
                code: "VERIFICATION_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Agents cannot self-certify Task completion; independent LiteCowork verification is required"
                    .to_owned(),
            }),
            "litecowork.artifacts.read" => self.handle_artifacts_read(args),
            "litecowork.artifacts.publish" => tool_failure(CapabilityFailure {
                code: "ARTIFACT_GRANT_REQUIRED",
                disposition: "NO_EFFECT",
                recovery: "REQUEST_APPROVAL",
                message: "Publishing an Artifact requires an authorized Workspace/Task write scope"
                    .to_owned(),
            }),
            "litecowork.user.ask" => self.handle_user_ask(args),
            _ => tool_failure(CapabilityFailure {
                code: "UNKNOWN_TOOL",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: format!("Unknown LiteCowork Gateway tool: {name}"),
            }),
        }
    }

    fn handle_capabilities_search(&self, args: &Value) -> Value {
        let limit = match parse_search_limit(args) {
            Ok(limit) => limit,
            Err(failure) => return tool_failure(failure),
        };
        let query = match parse_optional_query(args) {
            Ok(query) => query,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "items": [],
                "note": "No activated capability catalog entries are bound to this session scope."
            }));
        };
        let mut path = format!("/v1/discover/search?limit={limit}");
        if let Some(q) = query.as_deref() {
            path.push_str("&q=");
            path.push_str(&encode_query_component(q));
        }
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let items = resp
                    .body
                    .get("items")
                    .or_else(|| resp.body.get("candidates"))
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let mut payload = json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "source": "operator_ipc",
                    "items": items,
                });
                if let Some(obj) = payload.as_object_mut() {
                    if let Some(status) = resp.body.get("provider_status") {
                        obj.insert("provider_status".to_owned(), status.clone());
                    }
                    if let Some(hosts) = resp
                        .body
                        .get("capability_hosts")
                        .or_else(|| resp.body.get("host_observations"))
                    {
                        obj.insert("capability_hosts".to_owned(), hosts.clone());
                    }
                    if let Some(cursor) = resp.body.get("next_cursor") {
                        obj.insert("next_cursor".to_owned(), cursor.clone());
                    }
                }
                tool_ok(payload)
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_capabilities_describe(&self, args: &Value) -> Value {
        let raw_ref = args
            .get("capability_ref")
            .and_then(Value::as_str)
            .unwrap_or("");
        let capability_ref = match validate_path_segment(raw_ref, "capability_ref") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "CAPABILITY_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: "Capability reference is not resolved or authorized in this session scope"
                    .to_owned(),
            });
        };
        let path = format!("/v1/discover/items/{capability_ref}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "capability": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "CAPABILITY_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "DISCOVER_ALTERNATIVE",
                message: format!(
                    "Capability reference '{capability_ref}' was not found in Workspace '{workspace_id}'"
                ),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_capabilities_list_active(&self) -> Value {
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": self.config.workspace_id,
                "activations": []
            }));
        };
        let readiness = match transport.get_json("/v1/operator/readiness", Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => resp.body,
            Ok(resp) => return tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => return tool_failure(operator_unavailable_failure(&err)),
        };

        let runtime_id = readiness
            .get("runtime_id")
            .or_else(|| readiness.get("local_runtime_id"))
            .or_else(|| readiness.pointer("/runtime/runtime_id"))
            .and_then(Value::as_str)
            .and_then(|id| validate_path_segment(id, "runtime_id").ok());

        if let Some(ref rt_id) = runtime_id {
            let hosts_path = format!("/v1/runtimes/{rt_id}/capability-hosts?limit=50");
            match transport.get_json(&hosts_path, Some(workspace_id)) {
                Ok(resp) if (200..=299).contains(&resp.status) => {
                    let hosts = resp
                        .body
                        .get("items")
                        .or_else(|| resp.body.get("capability_hosts"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let activations: Vec<Value> = hosts
                        .iter()
                        .filter(|host| {
                            host.get("active_activation_count")
                                .and_then(Value::as_u64)
                                .unwrap_or(0)
                                > 0
                        })
                        .cloned()
                        .collect();
                    return tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "runtime_id": rt_id,
                        "source": "operator_ipc",
                        "activations": activations,
                        "capability_hosts": hosts,
                    }));
                }
                Ok(_) => {
                    // Fall through to discover/search host observation projection when the
                    // Runtime has no active EXECUTOR binding for this Workspace.
                }
                Err(err) => return tool_failure(operator_unavailable_failure(&err)),
            }
        }

        match transport.get_json("/v1/discover/search?limit=50", Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let hosts = resp
                    .body
                    .get("capability_hosts")
                    .or_else(|| resp.body.get("host_observations"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let activations: Vec<Value> = hosts
                    .iter()
                    .filter(|host| {
                        host.get("active_activation_count")
                            .and_then(Value::as_u64)
                            .unwrap_or(0)
                            > 0
                    })
                    .cloned()
                    .collect();
                tool_ok(json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "runtime_id": runtime_id,
                    "source": "operator_ipc",
                    "activations": activations,
                    "capability_hosts": hosts,
                }))
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_skills_search(&self, args: &Value) -> Value {
        let limit = match parse_search_limit(args) {
            Ok(limit) => limit,
            Err(failure) => return tool_failure(failure),
        };
        let query = match parse_optional_query(args) {
            Ok(query) => query,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_ok(json!({
                "scope": self.config.scope,
                "items": [],
                "note": "No scoped skills are currently pinned for this session."
            }));
        };
        let path = format!("/v1/skills?limit={limit}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let mut items = resp
                    .body
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if let Some(q) = query.as_deref() {
                    let q_lower = q.to_ascii_lowercase();
                    items.retain(|item| json_item_matches_query(item, &q_lower));
                }
                let mut payload = json!({
                    "scope": self.config.scope,
                    "workspace_id": workspace_id,
                    "source": "operator_ipc",
                    "items": items,
                });
                if let Some(obj) = payload.as_object_mut()
                    && let Some(cursor) = resp.body.get("next_cursor")
                {
                    obj.insert("next_cursor".to_owned(), cursor.clone());
                }
                tool_ok(payload)
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_agents_search(&self, args: &Value) -> Value {
        let filter = args.get("provider_key").and_then(Value::as_str);
        let rows: Vec<Value> = crate::agents::provider_conformance::provider_conformance_matrix()
            .iter()
            .filter(|row| {
                filter
                    .map(|k| {
                        row.registry_agent_id.eq_ignore_ascii_case(k)
                            || row.module_id.eq_ignore_ascii_case(k)
                    })
                    .unwrap_or(true)
            })
            .map(|row| {
                json!({
                    "module_id": row.module_id,
                    "module_version": row.module_version,
                    "registry_agent_id": row.registry_agent_id,
                    "protocol": row.protocol,
                    "production_dispatchable": row.production_dispatchable,
                    "conversation_dispatch": format!("{:?}", row.dimensions.conversation_dispatch),
                    "protocol_version": format!("{:?}", row.dimensions.protocol_version),
                    "permission_allow_deny_defer": format!("{:?}", row.dimensions.permission_allow_deny_defer),
                })
            })
            .collect();

        if let Some((transport, workspace_id)) = self.bound_operator() {
            match transport.get_json("/v1/agent-bindings", Some(workspace_id)) {
                Ok(resp) if (200..=299).contains(&resp.status) => {
                    let mut bindings = resp
                        .body
                        .get("items")
                        .or_else(|| resp.body.get("bindings"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(k) = filter {
                        let k_lower = k.to_ascii_lowercase();
                        bindings.retain(|item| {
                            ["provider_key", "registry_agent_id", "agent_id", "module_id"]
                                .iter()
                                .any(|field| {
                                    item.get(*field)
                                        .and_then(Value::as_str)
                                        .is_some_and(|v| v.to_ascii_lowercase() == k_lower)
                                })
                        });
                    }
                    return tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "source": "operator_ipc",
                        "agents": rows,
                        "bindings": bindings,
                    }));
                }
                Ok(resp) => {
                    return tool_failure(CapabilityFailure {
                        code: "OPERATOR_UNAVAILABLE",
                        disposition: "NO_EFFECT",
                        recovery: "RETRY_LATER",
                        message: format!(
                            "operator IPC returned HTTP {} for /v1/agent-bindings",
                            resp.status
                        ),
                    });
                }
                Err(error) => {
                    return tool_failure(CapabilityFailure {
                        code: "OPERATOR_UNAVAILABLE",
                        disposition: "NO_EFFECT",
                        recovery: "RETRY_LATER",
                        message: format!(
                            "operator IPC unavailable for /v1/agent-bindings: {error}"
                        ),
                    });
                }
            }
        }

        tool_ok(json!({
            "scope": self.config.scope,
            "agents": rows
        }))
    }

    fn handle_agents_status(&self, args: &Value) -> Value {
        let raw_attempt_id = args
            .get("attempt_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let attempt_id = match validate_path_segment(raw_attempt_id, "attempt_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Multi-agent delegation requires an admitted Task Attempt and authorized worker profile"
                    .to_owned(),
            });
        };
        let Some(raw_task_id) = self.config.task_id.as_deref() else {
            return tool_failure(CapabilityFailure {
                code: "DELEGATION_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No --task-id scope is bound to inspect delegated Attempt status"
                    .to_owned(),
            });
        };
        let task_id = match validate_path_segment(raw_task_id, "task_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let path = format!("/v1/tasks/{task_id}/attempts");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => {
                let items = resp
                    .body
                    .get("items")
                    .or_else(|| resp.body.get("attempts"))
                    .and_then(Value::as_array);
                let matched = items.and_then(|arr| {
                    arr.iter().find(|item| {
                        item.get("attempt_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            == Some(attempt_id.as_str())
                    })
                });
                match matched {
                    Some(attempt) => tool_ok(json!({
                        "scope": self.config.scope,
                        "workspace_id": workspace_id,
                        "task_id": task_id,
                        "source": "operator_ipc",
                        "attempt": attempt,
                    })),
                    None => tool_failure(CapabilityFailure {
                        code: "ATTEMPT_NOT_FOUND",
                        disposition: "NO_EFFECT",
                        recovery: "STOP",
                        message: format!(
                            "Attempt '{attempt_id}' was not found under Task '{task_id}'"
                        ),
                    }),
                }
            }
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_task_read(&self, args: &Value) -> Value {
        let raw_task_id = args.get("task_id").and_then(Value::as_str).unwrap_or("");
        let task_id = match validate_path_segment(raw_task_id, "task_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "TASK_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Task store scope is attached to this MCP bridge session"
                    .to_owned(),
            });
        };
        let path = format!("/v1/tasks/{task_id}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "task": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "TASK_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: format!("Task '{task_id}' was not found in Workspace '{workspace_id}'"),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_artifacts_read(&self, args: &Value) -> Value {
        let raw_artifact_id = args
            .get("artifact_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let artifact_id = match validate_path_segment(raw_artifact_id, "artifact_id") {
            Ok(val) => val,
            Err(failure) => return tool_failure(failure),
        };
        let Some((transport, workspace_id)) = self.bound_operator() else {
            return tool_failure(CapabilityFailure {
                code: "ARTIFACT_SCOPE_UNAVAILABLE",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "No durable Artifact store scope is attached to this MCP bridge session"
                    .to_owned(),
            });
        };
        let path = format!("/v1/artifacts/{artifact_id}");
        match transport.get_json(&path, Some(workspace_id)) {
            Ok(resp) if (200..=299).contains(&resp.status) => tool_ok(json!({
                "scope": self.config.scope,
                "workspace_id": workspace_id,
                "source": "operator_ipc",
                "artifact": resp.body,
            })),
            Ok(resp) if resp.status == 404 => tool_failure(CapabilityFailure {
                code: "ARTIFACT_NOT_FOUND",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: format!(
                    "Artifact '{artifact_id}' was not found in Workspace '{workspace_id}'"
                ),
            }),
            Ok(resp) => tool_failure(operator_status_failure(resp.status, &resp.body)),
            Err(err) => tool_failure(operator_unavailable_failure(&err)),
        }
    }

    fn handle_user_ask(&self, args: &Value) -> Value {
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        if !matches!(kind, "QUESTION" | "DECISION" | "RESOURCE_SELECTION") {
            return tool_failure(CapabilityFailure {
                code: "INVALID_ARGUMENT",
                disposition: "NO_EFFECT",
                recovery: "REPLAN",
                message: "litecowork.user.ask accepts only QUESTION, DECISION, or RESOURCE_SELECTION (never APPROVAL or EXTERNAL_AUTHORIZATION)"
                    .to_owned(),
            });
        }
        if contains_sensitive_pattern(args) {
            return tool_failure(CapabilityFailure {
                code: "SENSITIVE_INPUT_UNSUPPORTED",
                disposition: "NO_EFFECT",
                recovery: "STOP",
                message: "Credentials, tokens, and secrets cannot be requested via litecowork.user.ask; use the owning Connection/SecretStore flow"
                    .to_owned(),
            });
        }
        tool_failure(CapabilityFailure {
            code: "USER_ASK_HOST_UNBOUND",
            disposition: "NO_EFFECT",
            recovery: "STOP",
            message: "No interactive desktop UserRequest channel is attached to this stdio bridge session"
                .to_owned(),
        })
    }

    pub(crate) fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let mut limited = (&mut reader).take((MAX_MCP_LINE_BYTES + 1) as u64);
            let bytes = limited.read_until(b'\n', &mut buf)?;
            if bytes == 0 {
                break;
            }
            if buf.len() > MAX_MCP_LINE_BYTES {
                // Drain until end of line using a fixed-size stack buffer with a strict
                // byte cap so an adversarial oversized frame cannot OOM the bridge.
                const MAX_DRAIN_BYTES: usize = 16 * 1024 * 1024;
                let mut drained = 0usize;
                let mut found_newline = buf.ends_with(b"\n");
                let mut scratch = [0u8; 4096];
                while !found_newline && drained < MAX_DRAIN_BYTES {
                    let read = reader.read(&mut scratch)?;
                    if read == 0 {
                        break;
                    }
                    drained = drained.saturating_add(read);
                    if scratch[..read].contains(&b'\n') {
                        found_newline = true;
                        break;
                    }
                }
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": "Request line exceeds maximum size" }
                });
                writeln!(writer, "{err}")?;
                writer.flush()?;
                if !found_newline {
                    break;
                }
                continue;
            }
            let line = String::from_utf8_lossy(&buf);
            if let Some(response) = self.handle_line(&line) {
                writeln!(writer, "{response}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

pub(crate) fn run_cli(args: &[String]) -> ExitCode {
    let mut config = BridgeConfig::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => {
                println!(
                    "litecoworkd mcp-bridge — local LiteCowork Gateway MCP stdio server\n\nUSAGE:\n    litecoworkd mcp-bridge [--scope <conversation|task_planning|attempt_execution>] [--data-dir <dir>] [--workspace-id <id>] [--task-id <id>]"
                );
                return ExitCode::SUCCESS;
            }
            "--data-dir" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --data-dir requires a value");
                    return ExitCode::from(2);
                };
                config.data_dir = Some(PathBuf::from(val));
                index += 2;
            }
            "--workspace-id" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --workspace-id requires a value");
                    return ExitCode::from(2);
                };
                config.workspace_id = Some(val.clone());
                index += 2;
            }
            "--task-id" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --task-id requires a value");
                    return ExitCode::from(2);
                };
                config.task_id = Some(val.clone());
                index += 2;
            }
            "--scope" => {
                let Some(val) = args.get(index + 1) else {
                    eprintln!("litecoworkd mcp-bridge: --scope requires a value");
                    return ExitCode::from(2);
                };
                let Some(scope) = BridgeScope::parse_cli(val) else {
                    eprintln!("litecoworkd mcp-bridge: invalid --scope '{val}'");
                    return ExitCode::from(2);
                };
                config.scope = scope;
                index += 2;
            }
            other => {
                eprintln!("litecoworkd mcp-bridge: unsupported argument '{other}'");
                return ExitCode::from(2);
            }
        }
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut server = McpBridgeServer::new(config);
    match server.serve_stdio(stdin.lock(), stdout.lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("litecoworkd mcp-bridge: {error}");
            ExitCode::FAILURE
        }
    }
}

include!("../mcp_bridge_tests.rs");
