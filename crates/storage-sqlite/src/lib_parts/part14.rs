fn get_current_local_runtime_workspace_binding(
    connection: &Connection,
    lookup: &LocalRuntimeWorkspaceBindingLookup,
) -> Result<Option<RuntimeWorkspaceBindingRecord>, StoreError> {
    let row: Option<RuntimeWorkspaceBindingRow> = connection.query_row(
        "SELECT b.runtime_workspace_binding_id, b.runtime_id, b.workspace_id, b.enrollment_mode, b.status, b.roles_json, b.created_at, b.activated_at, b.version FROM runtime_workspace_bindings b JOIN workspaces w ON w.workspace_id = b.workspace_id JOIN runtimes r ON r.runtime_id = b.runtime_id JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE w.owner_principal_id = ?1 AND w.workspace_id = ?2 AND w.status = 'ACTIVE' AND b.workspace_id = ?2 AND b.runtime_id = ?3 AND b.status = 'ACTIVE' AND b.revoked_at IS NULL AND r.current_incarnation_id = ?4 AND i.runtime_incarnation_id = ?4 AND ((r.availability = 'ONLINE' AND i.recovery_state = 'READY') OR (r.availability = 'DEGRADED' AND i.recovery_state = 'DEGRADED')) AND r.trust_zone = 'PERSONAL_DEVICE' AND EXISTS (SELECT 1 FROM json_each(r.roles_json) rr WHERE rr.value = 'OPERATOR_ENDPOINT') AND EXISTS (SELECT 1 FROM json_each(b.roles_json) br WHERE br.value = 'EXECUTOR') AND EXISTS (SELECT 1 FROM json_each(b.roles_json) br WHERE br.value = 'OPERATOR_ENDPOINT')",
        params![lookup.owner_principal_id, lookup.workspace_id, lookup.runtime_id, lookup.runtime_incarnation_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)),
    ).optional().map_err(map_database_error)?;
    let Some((
        runtime_workspace_binding_id,
        runtime_id,
        workspace_id,
        enrollment_mode,
        status,
        roles_json,
        created_at,
        activated_at,
        version,
    )) = row
    else {
        return Ok(None);
    };
    let roles = serde_json::from_str(&roles_json).map_err(|error| {
        StoreError::Integrity(format!(
            "stored Runtime Workspace roles are malformed: {error}"
        ))
    })?;
    Ok(Some(RuntimeWorkspaceBindingRecord {
        runtime_workspace_binding_id,
        runtime_id,
        workspace_id,
        enrollment_mode,
        status,
        roles,
        created_at,
        activated_at,
        revoked_at: None,
        version: from_sql_i64(version, "Runtime Workspace binding version")?,
    }))
}

fn validate_runtime_workspace_binding_page_request(
    request: &storage_core::RuntimeWorkspaceBindingPageRequest,
) -> Result<(), StoreError> {
    validate_nonempty(&[&request.owner_principal_id, &request.workspace_id])?;
    if request.owner_principal_id.len() > 256
        || request.workspace_id.len() > 256
        || request
            .after_binding_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.len() > 256)
        || !(1..=201).contains(&request.limit)
    {
        return Err(StoreError::Invalid(
            "Runtime Workspace binding page query is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn list_workspace_runtime_bindings_page(
    connection: &Connection,
    request: &storage_core::RuntimeWorkspaceBindingPageRequest,
) -> Result<Vec<RuntimeWorkspaceBindingRecord>, StoreError> {
    validate_runtime_workspace_binding_page_request(request)?;
    let limit = i64::try_from(request.limit).map_err(|_| {
        StoreError::Invalid("Runtime Workspace binding page limit is invalid".to_owned())
    })?;
    let mut statement = connection
        .prepare(
            "SELECT b.runtime_workspace_binding_id, b.runtime_id, b.workspace_id,
                    b.enrollment_mode, b.status, b.roles_json, b.created_at,
                    b.activated_at, b.revoked_at, b.version
             FROM runtime_workspace_bindings b
             WHERE b.workspace_id = ?1
               AND EXISTS (
                 SELECT 1 FROM workspaces w
                 WHERE w.workspace_id = b.workspace_id
                   AND w.owner_principal_id = ?2
               )
               AND (?3 IS NULL OR b.runtime_workspace_binding_id COLLATE BINARY > ?3)
             ORDER BY b.runtime_workspace_binding_id COLLATE BINARY ASC
             LIMIT ?4",
        )
        .map_err(map_database_error)?;
    let rows = statement
        .query_map(
            params![
                request.workspace_id,
                request.owner_principal_id,
                request.after_binding_id,
                limit,
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            },
        )
        .map_err(map_database_error)?;
    rows.map(|row| {
        let (
            runtime_workspace_binding_id,
            runtime_id,
            workspace_id,
            enrollment_mode,
            status,
            roles_json,
            created_at,
            activated_at,
            revoked_at,
            version,
        ) = row.map_err(map_database_error)?;
        let roles = serde_json::from_str(&roles_json).map_err(|error| {
            StoreError::Integrity(format!(
                "stored Runtime Workspace roles are malformed: {error}"
            ))
        })?;
        Ok(RuntimeWorkspaceBindingRecord {
            runtime_workspace_binding_id,
            runtime_id,
            workspace_id,
            enrollment_mode,
            status,
            roles,
            created_at,
            activated_at,
            revoked_at,
            version: from_sql_i64(version, "Runtime Workspace binding version")?,
        })
    })
    .collect()
}

fn enroll_local_runtime_transaction(
    connection: &mut Connection,
    request: LocalRuntimeWorkspaceEnrollmentRequest,
    request_digest: String,
    binding: RuntimeWorkspaceBindingRecord,
) -> Result<RuntimeWorkspaceBindingRecord, StoreError> {
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    if let Some(replay) = verify_request_receipt::<RuntimeWorkspaceBindingRecord>(
        &tx,
        &request.request.principal_id,
        &request.request.request_id,
        &request_digest,
    )? {
        return Ok(replay);
    }

    let workspace: Option<(String, String, i64)> = tx
        .query_row(
            "SELECT owner_principal_id, status, version FROM workspaces WHERE workspace_id = ?1",
            [&request.workspace_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((owner, status, actual_version)) = workspace else {
        return Err(StoreError::NotFound);
    };
    if owner != request.request.principal_id || status != "ACTIVE" {
        return Err(StoreError::NotFound);
    }
    let actual_version = from_sql_i64(actual_version, "Workspace version")?;
    if actual_version != request.expected_workspace_version {
        return Err(StoreError::Conflict {
            expected: Some(request.expected_workspace_version),
            actual: Some(actual_version),
        });
    }

    let runtime: Option<RuntimeRegistrationRow> = tx.query_row(
        "SELECT r.current_incarnation_id, r.availability, r.trust_zone, r.roles_json, i.recovery_state FROM runtimes r LEFT JOIN runtime_incarnations i ON i.runtime_id = r.runtime_id AND i.runtime_incarnation_id = r.current_incarnation_id WHERE r.runtime_id = ?1",
        [&request.runtime_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
    ).optional().map_err(map_database_error)?;
    let Some((
        current_incarnation,
        availability,
        trust_zone,
        runtime_roles_json,
        incarnation_state,
    )) = runtime
    else {
        return Err(StoreError::NotFound);
    };
    if current_incarnation.as_deref() != Some(request.runtime_incarnation_id.as_str()) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let runtime_roles: Vec<String> =
        serde_json::from_str(&runtime_roles_json).map_err(|error| {
            StoreError::Integrity(format!("stored Runtime roles are malformed: {error}"))
        })?;
    if !matches!(
        (availability.as_str(), incarnation_state.as_deref()),
        ("ONLINE", Some("READY")) | ("DEGRADED", Some("DEGRADED"))
    ) || trust_zone != "PERSONAL_DEVICE"
        || !runtime_roles.iter().any(|role| role == "OPERATOR_ENDPOINT")
    {
        return Err(StoreError::Invalid(
            "local Runtime must be the current serving PERSONAL_DEVICE Operator Runtime".to_owned(),
        ));
    }

    let duplicate_open_binding: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runtime_workspace_bindings WHERE runtime_id = ?1 AND workspace_id = ?2 AND status IN ('PENDING', 'ACTIVE'))",
        params![request.runtime_id, request.workspace_id],
        |row| row.get(0),
    ).map_err(map_database_error)?;
    if duplicate_open_binding {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let roles_json = String::from_utf8(canonical_json(&binding.roles)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO runtime_workspace_bindings(runtime_workspace_binding_id, runtime_id, workspace_id, enrollment_mode, status, roles_json, created_at, activated_at, revoked_at, version) VALUES (?1, ?2, ?3, 'LOCAL_ENROLLMENT', 'ACTIVE', ?4, ?5, ?5, NULL, 1)",
        params![binding.runtime_workspace_binding_id, binding.runtime_id, binding.workspace_id, roles_json, binding.created_at],
    ).map_err(map_database_error)?;

    let principal_json = String::from_utf8(canonical_json(&json!({
        "principal_id": request.request.principal_id,
        "kind": "USER",
    }))?)
    .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let resource_ref_json = String::from_utf8(canonical_json(&json!({
        "kind": "RUNTIME_ROLE",
        "runtime_id": binding.runtime_id,
        "runtime_workspace_binding_id": binding.runtime_workspace_binding_id,
        "roles": binding.roles,
    }))?)
    .map_err(|error| StoreError::Invalid(error.to_string()))?;
    let audit_identity = json!({
        "runtime_workspace_binding_id": binding.runtime_workspace_binding_id,
        "runtime_id": binding.runtime_id,
        "runtime_incarnation_id": request.runtime_incarnation_id,
        "workspace_id": binding.workspace_id,
        "enrollment_mode": binding.enrollment_mode,
        "status": binding.status,
        "roles": binding.roles,
    });
    let audit_digest = digest(&canonical_json(&audit_identity)?);
    let audit_record_id = format!("audit_runtime_enrollment_{}", &audit_digest[7..]);
    tx.execute(
        "INSERT INTO audit_records(audit_record_id, workspace_id, principal_json, action, resource_ref_json, decision, reason_code, correlation_id, occurred_at, payload_digest) VALUES (?1, ?2, ?3, 'runtime.workspace.local_enrollment', ?4, 'ALLOW', 'OWNER_REQUESTED_LOCAL_ENROLLMENT', ?5, ?6, ?7)",
        params![audit_record_id, binding.workspace_id, principal_json, resource_ref_json, request.correlation_id, request.now, audit_digest],
    ).map_err(map_database_error)?;

    let response_json = String::from_utf8(canonical_json(&binding)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    tx.execute(
        "INSERT INTO request_dedup(principal_id, request_id, request_digest, response_json, response_digest, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![request.request.principal_id, request.request.request_id, request_digest, response_json, digest(response_json.as_bytes()), request.now],
    ).map_err(map_database_error)?;
    tx.commit().map_err(map_database_error)?;
    Ok(binding)
}

fn validate_nonempty(values: &[&str]) -> Result<(), StoreError> {
    if values
        .iter()
        .any(|value| value.trim().is_empty() || value.contains('\0'))
    {
        return Err(StoreError::Invalid(
            "required identifier is empty or invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_agent_profile(
    profile: &AgentProfileRecord,
    endpoints: &[AgentEndpointRecord],
) -> Result<(), StoreError> {
    validate_nonempty(&[
        &profile.agent_profile_id,
        &profile.provider_key,
        &profile.display_name,
    ])?;
    validate_timestamp(&profile.discovered_at)?;
    if profile.agent_profile_id.len() > 256
        || profile.provider_key.len() > 128
        || profile.display_name.len() > 256
        || endpoints.is_empty()
    {
        return Err(StoreError::Invalid(
            "AgentProfile identity or endpoint set is invalid".to_owned(),
        ));
    }
    let mut ids = std::collections::HashSet::new();
    for endpoint in endpoints {
        validate_nonempty(&[
            &endpoint.endpoint_id,
            &endpoint.agent_profile_id,
            &endpoint.protocol,
            &endpoint.topology,
        ])?;
        if endpoint.agent_profile_id != profile.agent_profile_id
            || !matches!(
                endpoint.protocol.as_str(),
                "ACP" | "A2A" | "SDK" | "API" | "CLI" | "TERMINAL"
            )
            || !matches!(
                endpoint.topology.as_str(),
                "LOCAL_INTERACTIVE" | "REMOTE_AGENT_SERVICE" | "VENDOR_SERVICE" | "PROCESS_ADAPTER"
            )
            || endpoint.endpoint_id.len() > 256
            || !endpoint.capabilities.is_object()
            || !ids.insert(endpoint.endpoint_id.as_str())
        {
            return Err(StoreError::Invalid(
                "AgentEndpoint identity or capabilities are invalid".to_owned(),
            ));
        }
        if endpoint
            .protocol_version
            .as_ref()
            .is_some_and(|value| value.len() > 128 || value.contains('\0'))
        {
            return Err(StoreError::Invalid(
                "AgentEndpoint protocol version is invalid".to_owned(),
            ));
        }
        canonical_json(&endpoint.capabilities)?;
    }
    Ok(())
}

fn validate_local_endpoint_binding(
    binding: &storage_core::LocalAgentEndpointBindingInput,
) -> Result<(), StoreError> {
    validate_nonempty(&[
        &binding.endpoint_id,
        &binding.runtime_id,
        &binding.runtime_incarnation_id,
        &binding.endpoint_ref,
    ])?;
    validate_timestamp(&binding.observed_at)?;
    if binding.endpoint_id.len() > 256
        || binding.runtime_id.len() > 256
        || binding.runtime_incarnation_id.len() > 256
        || binding.endpoint_ref.len() > 4096
        || binding.endpoint_ref.chars().any(char::is_control)
    {
        return Err(StoreError::Invalid(
            "local AgentEndpoint locator is invalid".to_owned(),
        ));
    }
    if let Some(expiry) = &binding.expires_at {
        validate_timestamp(expiry)?;
        if parse_timestamp(expiry)? <= parse_timestamp(&binding.observed_at)? {
            return Err(StoreError::Invalid(
                "local AgentEndpoint binding expiry must follow observation".to_owned(),
            ));
        }
    }
    // URL user-info is credential material. Runtime locators must refer to credentials
    // held by a separate broker, never embed username/password or bearer tokens.
    if binding.endpoint_ref.find("://").is_some_and(|scheme| {
        let authority = binding.endpoint_ref[scheme + 3..]
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        authority.contains('@')
    }) {
        return Err(StoreError::Invalid(
            "endpoint URL must not embed credentials".to_owned(),
        ));
    }
    Ok(())
}

fn validate_runtime_offer(offer: &RuntimeOfferRecord) -> Result<(), StoreError> {
    validate_nonempty(&[
        &offer.runtime_id,
        &offer.runtime_incarnation_id,
        &offer.offer_kind,
        &offer.offer_ref,
        &offer.readiness,
    ])?;
    validate_timestamp(&offer.observed_at)?;
    validate_timestamp(&offer.expires_at)?;
    if offer.offer_kind != "AGENT_ENDPOINT"
        || !matches!(
            offer.readiness.as_str(),
            "AVAILABLE"
                | "STARTABLE"
                | "STARTING"
                | "READY"
                | "BUSY"
                | "DEGRADED"
                | "OFFLINE"
                | "NEEDS_AUTH"
                | "UNAVAILABLE"
        )
        || offer.offer_ref.len() > 256
        || !offer.constraints.is_object()
        || parse_timestamp(&offer.expires_at)? <= parse_timestamp(&offer.observed_at)?
    {
        return Err(StoreError::Invalid(
            "Agent RuntimeOffer is invalid".to_owned(),
        ));
    }
    canonical_json(&offer.constraints)?;
    Ok(())
}

fn validate_agent_binding_create(request: &AgentBindingCreateRequest) -> Result<(), StoreError> {
    let binding = &request.binding;
    validate_nonempty(&[
        &request.request.principal_id,
        &request.request.request_id,
        &binding.agent_binding_id,
        &binding.workspace_id,
        &binding.agent_profile_id,
    ])?;
    validate_timestamp(&request.now)?;
    validate_timestamp(&binding.created_at)?;
    if binding.enabled || binding.version != 1 || binding.configuration.as_object().is_none() {
        return Err(StoreError::Invalid(
            "new AgentBinding must be disabled at version 1 with object configuration".to_owned(),
        ));
    }
    // No adapter-specific, non-secret configuration schema is implemented yet.
    // Reject all keys until one exists instead of persisting arbitrary input that
    // could contain credential bytes in SQLite or aggregate-state blobs.
    if !binding
        .configuration
        .as_object()
        .is_some_and(|configuration| configuration.is_empty())
    {
        return Err(StoreError::Invalid("AgentBinding configuration is unavailable until an adapter-specific allowlist is implemented".to_owned()));
    }
    if request.request.principal_id.trim().is_empty() {
        return Err(StoreError::Invalid(
            "AgentBinding owner is required".to_owned(),
        ));
    }
    validate_endpoint_selection_policy(&binding.endpoint_selection_policy)?;
    if let Some(reference) = &binding.auth_ref {
        validate_secret_ref(reference)?;
        return Err(StoreError::Invalid(
            "AgentBinding auth_ref is unavailable until descriptor-declared credential slots and SecretStore ownership are implemented".to_owned(),
        ));
    }
    let payload = agent_binding_created_payload(binding, &request.request.principal_id);
    validate_binding_event(
        &request.event,
        binding,
        1,
        "agent.binding.created.v1",
        &payload,
    )?;
    Ok(())
}

fn validate_agent_binding_enable(request: &AgentBindingEnableRequest) -> Result<(), StoreError> {
    validate_nonempty(&[
        &request.request.principal_id,
        &request.request.request_id,
        &request.workspace_id,
        &request.agent_binding_id,
    ])?;
    validate_timestamp(&request.now)?;
    canonical_json(&request.request.request_payload)?;
    if request.expected_version == u64::MAX
        || request.event.workspace_id != request.workspace_id
        || request.event.entity_type != "AgentBinding"
        || request.event.entity_id != request.agent_binding_id
        || request.event.entity_revision != request.expected_version + 1
        || request.event.event_type != "agent.binding.changed.v1"
    {
        return Err(StoreError::Invalid(
            "AgentBinding enable event does not match the requested transition".to_owned(),
        ));
    }
    Ok(())
}

fn validate_agent_binding_disable(request: &AgentBindingDisableRequest) -> Result<(), StoreError> {
    validate_nonempty(&[
        &request.request.principal_id,
        &request.request.request_id,
        &request.workspace_id,
        &request.agent_binding_id,
    ])?;
    validate_timestamp(&request.now)?;
    canonical_json(&request.request.request_payload)?;
    if request.expected_version == u64::MAX
        || request.event.workspace_id != request.workspace_id
        || request.event.entity_type != "AgentBinding"
        || request.event.entity_id != request.agent_binding_id
        || request.event.entity_revision != request.expected_version + 1
        || request.event.event_type != "agent.binding.changed.v1"
    {
        return Err(StoreError::Invalid(
            "AgentBinding disable event does not match the requested transition".to_owned(),
        ));
    }
    Ok(())
}

fn validate_secret_ref(value: &Value) -> Result<(), StoreError> {
    let object = value.as_object().ok_or_else(|| {
        StoreError::Invalid("AgentBinding auth_ref must be a SecretRef object".to_owned())
    })?;
    let id = object
        .get("secret_ref_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let provider_ref = object
        .get("provider_ref")
        .and_then(Value::as_str)
        .unwrap_or("");
    let placement = object
        .get("placement")
        .and_then(Value::as_str)
        .unwrap_or("");
    if id.trim().is_empty()
        || provider_ref.trim().is_empty()
        || provider_ref.len() > 1024
        || id.len() > 256
        || id.contains('\0')
        || provider_ref.contains('\0')
        || !matches!(
            placement,
            "LOCAL_ONLY" | "CLOUD_AVAILABLE" | "RUNTIME_BOUND" | "EXTERNAL_AGENT_OWNED"
        )
        || object
            .keys()
            .any(|key| !matches!(key.as_str(), "secret_ref_id" | "provider_ref" | "placement"))
    {
        return Err(StoreError::Invalid(
            "AgentBinding SecretRef is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn validate_binding_event(
    event: &EventDraft,
    binding: &AgentBindingRecord,
    revision: u64,
    event_type: &str,
    payload: &Value,
) -> Result<(), StoreError> {
    validate_nonempty(&[
        &event.event_id,
        &event.origin_runtime_id,
        &event.correlation_id,
    ])?;
    if event.workspace_id != binding.workspace_id
        || event.entity_type != "AgentBinding"
        || event.entity_id != binding.agent_binding_id
        || event.entity_revision != revision
        || event.event_type != event_type
        || event.payload != *payload
    {
        return Err(StoreError::Invalid(
            "AgentBinding event identity or payload is invalid".to_owned(),
        ));
    }
    validate_timestamp(&event.hlc_timestamp)?;
    validate_timestamp(&event.recorded_at)?;
    if event.schema_version != 1 {
        return Err(StoreError::Invalid(
            "AgentBinding event schema version is invalid".to_owned(),
        ));
    }
    Ok(())
}

fn agent_binding_created_payload(binding: &AgentBindingRecord, principal_id: &str) -> Value {
    let mut payload = json!({
        "agent_binding_id": binding.agent_binding_id,
        "workspace_id": binding.workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": false,
        "to_enabled": false,
        "aggregate_version": binding.version,
        "requested_by": {"principal_id": principal_id, "kind": "USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        payload["runtime_id"] = Value::String(runtime_id.clone());
    }
    payload
}

fn agent_binding_enabled_payload(binding: &AgentBindingRecord, principal_id: &str) -> Value {
    let mut payload = json!({
        "agent_binding_id": binding.agent_binding_id,
        "workspace_id": binding.workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": false,
        "to_enabled": true,
        "aggregate_version": binding.version,
        "requested_by": {"principal_id": principal_id, "kind": "USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        payload["runtime_id"] = Value::String(runtime_id.clone());
    }
    payload
}

fn agent_binding_disabled_payload(binding: &AgentBindingRecord, principal_id: &str) -> Value {
    let mut payload = json!({
        "agent_binding_id": binding.agent_binding_id,
        "workspace_id": binding.workspace_id,
        "agent_profile_id": binding.agent_profile_id,
        "from_enabled": true,
        "to_enabled": false,
        "aggregate_version": binding.version,
        "requested_by": {"principal_id": principal_id, "kind": "USER"},
    });
    if let Some(runtime_id) = &binding.runtime_id {
        payload["runtime_id"] = Value::String(runtime_id.clone());
    }
    payload
}

fn validate_endpoint_selection_policy(policy: &Value) -> Result<(), StoreError> {
    let object = policy.as_object().ok_or_else(|| {
        StoreError::Invalid("endpoint selection policy must be an object".to_owned())
    })?;
    let mode = object.get("mode").and_then(Value::as_str).unwrap_or("");
    let valid_mode = match mode {
        "AUTO_COMPATIBLE" => object.get("endpoint_id").is_none(),
        "PINNED_ENDPOINT" => object
            .get("endpoint_id")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty()),
        _ => false,
    };
    let valid_string_array = |key: &str| {
        object.get(key).is_some_and(|value| {
            value.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|item| item.as_str().is_some_and(|text| !text.trim().is_empty()))
            })
        })
    };
    if !valid_mode
        || !valid_string_array("required_features")
        || !valid_string_array("preferred_topologies")
    {
        return Err(StoreError::Invalid(
            "endpoint selection policy is invalid".to_owned(),
        ));
    }
    let topologies = object
        .get("preferred_topologies")
        .and_then(Value::as_array)
        .expect("validated array");
    if topologies.iter().any(|item| {
        !matches!(
            item.as_str(),
            Some(
                "LOCAL_INTERACTIVE" | "REMOTE_AGENT_SERVICE" | "VENDOR_SERVICE" | "PROCESS_ADAPTER"
            )
        )
    }) {
        return Err(StoreError::Invalid(
            "endpoint selection policy contains an unknown topology".to_owned(),
        ));
    }
    Ok(())
}

fn parse_timestamp(value: &str) -> Result<OffsetDateTime, StoreError> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| StoreError::Invalid("timestamp is invalid".to_owned()))
}

fn put_agent_profile_transaction(
    connection: &mut Connection,
    profile: AgentProfileRecord,
    endpoints: Vec<AgentEndpointRecord>,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let stored: Option<(String, String, String)> = transaction.query_row(
        "SELECT provider_key, display_name, discovered_at FROM agent_profiles WHERE agent_profile_id = ?1",
        [&profile.agent_profile_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional().map_err(map_database_error)?;
    match stored {
        // `discovered_at` is the first successful durable insertion time, not a
        // caller-controlled identity field. Concurrent first probes may propose
        // different observation times; preserve the row that won the transaction.
        Some((provider, name, _discovered))
            if provider == profile.provider_key && name == profile.display_name => {}
        Some(_) => {
            return Err(StoreError::Integrity(
                "stable AgentProfile identity cannot be rewritten".to_owned(),
            ));
        }
        None => {
            transaction.execute(
                "INSERT INTO agent_profiles(agent_profile_id, provider_key, display_name, discovered_at) VALUES (?1, ?2, ?3, ?4)",
                params![profile.agent_profile_id, profile.provider_key, profile.display_name, profile.discovered_at],
            ).map_err(map_database_error)?;
        }
    }
    for endpoint in endpoints {
        let capabilities = String::from_utf8(canonical_json(&endpoint.capabilities)?)
            .map_err(|error| StoreError::Invalid(error.to_string()))?;
        let stored: Option<(String, String, String, Option<String>, String)> = transaction.query_row(
            "SELECT agent_profile_id, protocol, topology, protocol_version, capabilities_json FROM agent_endpoints WHERE endpoint_id = ?1",
            [&endpoint.endpoint_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional().map_err(map_database_error)?;
        // Query tuple order is normalized below; this explicit branch keeps stable
        // endpoint identity immutable across discovery refreshes.
        match stored {
            Some((profile_id, protocol, topology, protocol_version, old_capabilities))
                if profile_id == endpoint.agent_profile_id
                    && protocol == endpoint.protocol
                    && topology == endpoint.topology
                    && protocol_version == endpoint.protocol_version
                    && old_capabilities == capabilities => {}
            Some(_) => {
                return Err(StoreError::Integrity(
                    "stable AgentEndpoint identity cannot be rewritten".to_owned(),
                ));
            }
            None => {
                transaction.execute(
                    "INSERT INTO agent_endpoints(endpoint_id, agent_profile_id, protocol, topology, protocol_version, capabilities_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![endpoint.endpoint_id, endpoint.agent_profile_id, endpoint.protocol, endpoint.topology, endpoint.protocol_version, capabilities],
                ).map_err(map_database_error)?;
            }
        }
    }
    transaction.commit().map_err(map_database_error)
}

fn register_local_endpoint_binding_transaction(
    connection: &mut Connection,
    binding: storage_core::LocalAgentEndpointBindingInput,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current: Option<String> = transaction
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1",
            [&binding.runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .flatten();
    if current.as_deref() != Some(binding.runtime_incarnation_id.as_str()) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let endpoint_exists: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_endpoints WHERE endpoint_id = ?1)",
            [&binding.endpoint_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !endpoint_exists {
        return Err(StoreError::NotFound);
    }
    transaction.execute(
        "INSERT INTO agent_endpoint_bindings(endpoint_id, runtime_id, runtime_incarnation_id, endpoint_ref, observed_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(endpoint_id, runtime_incarnation_id) DO UPDATE SET endpoint_ref = excluded.endpoint_ref, observed_at = excluded.observed_at, expires_at = excluded.expires_at WHERE agent_endpoint_bindings.runtime_id = excluded.runtime_id",
        params![binding.endpoint_id, binding.runtime_id, binding.runtime_incarnation_id, binding.endpoint_ref, binding.observed_at, binding.expires_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)
}

fn get_local_endpoint_binding(
    connection: &Connection,
    runtime_id: &str,
    runtime_incarnation_id: &str,
    endpoint_id: &str,
    now: &str,
) -> Result<Option<LocalAgentEndpointBindingRecord>, StoreError> {
    connection.query_row(
        "SELECT b.endpoint_ref, b.observed_at, b.expires_at FROM agent_endpoint_bindings b JOIN runtimes r ON r.runtime_id = b.runtime_id WHERE b.runtime_id = ?1 AND b.runtime_incarnation_id = ?2 AND b.endpoint_id = ?3 AND r.current_incarnation_id = b.runtime_incarnation_id AND julianday(b.observed_at) <= julianday(?4) AND (b.expires_at IS NULL OR julianday(b.expires_at) > julianday(?4))",
        params![runtime_id, runtime_incarnation_id, endpoint_id, now],
        |row| Ok(LocalAgentEndpointBindingRecord {
            endpoint_id: endpoint_id.to_owned(), runtime_id: runtime_id.to_owned(), runtime_incarnation_id: runtime_incarnation_id.to_owned(),
            endpoint_ref: row.get(0)?, observed_at: row.get(1)?, expires_at: row.get(2)?,
        }),
    ).optional().map_err(map_database_error)
}

fn publish_runtime_offer_transaction(
    connection: &mut Connection,
    offer: RuntimeOfferRecord,
) -> Result<(), StoreError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_database_error)?;
    let current: Option<String> = transaction
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1",
            [&offer.runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?
        .flatten();
    if current.as_deref() != Some(offer.runtime_incarnation_id.as_str()) {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    let endpoint_bound: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_endpoint_bindings b WHERE b.endpoint_id = ?1 AND b.runtime_id = ?2 AND b.runtime_incarnation_id = ?3 AND (b.expires_at IS NULL OR julianday(b.expires_at) > julianday(?4)))",
        params![offer.offer_ref, offer.runtime_id, offer.runtime_incarnation_id, offer.observed_at], |row| row.get(0),
    ).map_err(map_database_error)?;
    if !endpoint_bound {
        return Err(StoreError::Invalid(
            "RuntimeOffer requires a current local endpoint binding".to_owned(),
        ));
    }
    let constraints = String::from_utf8(canonical_json(&offer.constraints)?)
        .map_err(|error| StoreError::Invalid(error.to_string()))?;
    transaction.execute(
        "INSERT INTO runtime_offers(runtime_id, runtime_incarnation_id, offer_kind, offer_ref, compatible, readiness, constraints_json, observed_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT(runtime_id, runtime_incarnation_id, offer_kind, offer_ref) DO UPDATE SET compatible = excluded.compatible, readiness = excluded.readiness, constraints_json = excluded.constraints_json, observed_at = excluded.observed_at, expires_at = excluded.expires_at",
        params![offer.runtime_id, offer.runtime_incarnation_id, offer.offer_kind, offer.offer_ref, if offer.compatible { 1_i64 } else { 0_i64 }, offer.readiness, constraints, offer.observed_at, offer.expires_at],
    ).map_err(map_database_error)?;
    transaction.commit().map_err(map_database_error)
}

fn list_runtime_offers_transaction(
    connection: &mut Connection,
    request: RuntimeOfferPageRequest,
) -> Result<Vec<RuntimeOfferRecord>, StoreError> {
    let RuntimeOfferPageRequest {
        owner_principal_id,
        workspace_id,
        runtime_id,
        expected_incarnation_id,
        now,
        after,
        limit,
    } = request;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(map_database_error)?;
    workspace_owner_active(&transaction, &owner_principal_id, &workspace_id)?;

    let authorized_binding: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_workspace_bindings rwb WHERE rwb.runtime_id = ?1 AND rwb.workspace_id = ?2 AND rwb.status = 'ACTIVE' AND rwb.revoked_at IS NULL AND EXISTS (SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR'))",
            params![runtime_id, workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !authorized_binding {
        return Err(StoreError::NotFound);
    }

    let runtime: Option<(Option<String>, String)> = transaction
        .query_row(
            "SELECT current_incarnation_id, availability FROM runtimes WHERE runtime_id = ?1",
            [&runtime_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some((Some(current_incarnation_id), availability)) = runtime else {
        return Ok(Vec::new());
    };
    if expected_incarnation_id
        .as_deref()
        .is_some_and(|expected| expected != current_incarnation_id)
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }
    if !matches!(availability.as_str(), "ONLINE" | "DEGRADED") {
        return Ok(Vec::new());
    }
    let recovery_ready: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_incarnations WHERE runtime_id = ?1 AND runtime_incarnation_id = ?2 AND recovery_state IN ('READY', 'DEGRADED'))",
            params![runtime_id, current_incarnation_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !recovery_ready {
        return Ok(Vec::new());
    }

    let (after_kind, after_ref) = after
        .map(|position| (Some(position.offer_kind), Some(position.offer_ref)))
        .unwrap_or((None, None));
    let mut statement = transaction
        .prepare(
            "SELECT o.runtime_id, o.runtime_incarnation_id, o.offer_kind, o.offer_ref, o.compatible, o.readiness, o.constraints_json, o.observed_at, o.expires_at FROM runtime_offers o JOIN agent_endpoint_bindings eb ON eb.runtime_id = o.runtime_id AND eb.runtime_incarnation_id = o.runtime_incarnation_id AND eb.endpoint_id = o.offer_ref WHERE o.runtime_id = ?1 AND o.runtime_incarnation_id = ?2 AND o.offer_kind = 'AGENT_ENDPOINT' AND julianday(o.observed_at) <= julianday(?3) AND julianday(o.expires_at) > julianday(?3) AND (eb.expires_at IS NULL OR julianday(eb.expires_at) > julianday(?3)) AND (?4 IS NULL OR o.offer_kind > ?4 OR (o.offer_kind = ?4 AND o.offer_ref > ?5)) ORDER BY o.offer_kind, o.offer_ref LIMIT ?6",
        )
        .map_err(map_database_error)?;
    let offers = statement
        .query_map(
            params![
                runtime_id,
                current_incarnation_id,
                now,
                after_kind,
                after_ref,
                limit as i64
            ],
            |row| {
                let constraints_json: String = row.get(6)?;
                Ok(RuntimeOfferRecord {
                    runtime_id: row.get(0)?,
                    runtime_incarnation_id: row.get(1)?,
                    offer_kind: row.get(2)?,
                    offer_ref: row.get(3)?,
                    compatible: row.get::<_, i64>(4)? != 0,
                    readiness: row.get(5)?,
                    constraints: serde_json::from_str(&constraints_json)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    observed_at: row.get(7)?,
                    expires_at: row.get(8)?,
                })
            },
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    drop(statement);
    transaction.commit().map_err(map_database_error)?;
    Ok(offers)
}

fn list_runtime_capability_hosts_transaction(
    connection: &mut Connection,
    request: RuntimeCapabilityHostPageRequest,
) -> Result<Vec<RuntimeCapabilityHostRecord>, StoreError> {
    let RuntimeCapabilityHostPageRequest {
        owner_principal_id,
        workspace_id,
        runtime_id,
        expected_incarnation_id,
        now,
        after,
        limit,
    } = request;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(map_database_error)?;
    workspace_owner_active(&transaction, &owner_principal_id, &workspace_id)?;

    let authorized_binding: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_workspace_bindings rwb WHERE rwb.runtime_id = ?1 AND rwb.workspace_id = ?2 AND rwb.status = 'ACTIVE' AND rwb.revoked_at IS NULL AND EXISTS (SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR'))",
            params![runtime_id, workspace_id],
            |row| row.get(0),
        )
        .map_err(map_database_error)?;
    if !authorized_binding {
        return Err(StoreError::NotFound);
    }

    let runtime: Option<Option<String>> = transaction
        .query_row(
            "SELECT current_incarnation_id FROM runtimes WHERE runtime_id = ?1",
            [&runtime_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_database_error)?;
    let Some(Some(current_incarnation_id)) = runtime else {
        return Ok(Vec::new());
    };
    if expected_incarnation_id
        .as_deref()
        .is_some_and(|expected| expected != current_incarnation_id)
    {
        return Err(StoreError::Conflict {
            expected: None,
            actual: None,
        });
    }

    let after_host_id = after.map(|position| position.host_instance_id);
    let mut statement = transaction
        .prepare(
            "SELECT h.host_instance_id, h.runtime_id, h.runtime_incarnation_id, h.capability_ref_json, h.hosting_mode, h.sharing_policy, h.state, CASE WHEN julianday(h.observed_at) <= julianday(?4) AND julianday(h.expires_at) > julianday(?4) THEN h.health ELSE 'UNKNOWN' END, (SELECT COUNT(*) FROM capability_activation_host_bindings b JOIN capability_activations a ON a.activation_id = b.activation_id WHERE b.host_instance_id = h.host_instance_id AND a.workspace_id = ?2 AND a.status IN ('STARTING','ACTIVE','STOPPING')), h.observed_at, h.expires_at FROM capability_host_instances h WHERE h.runtime_id = ?1 AND h.runtime_incarnation_id = ?3 AND (?5 IS NULL OR h.host_instance_id COLLATE BINARY > ?5 COLLATE BINARY) ORDER BY h.host_instance_id COLLATE BINARY LIMIT ?6",
        )
        .map_err(map_database_error)?;
    let hosts = statement
        .query_map(
            params![
                runtime_id,
                workspace_id,
                current_incarnation_id,
                now,
                after_host_id,
                limit as i64,
            ],
            |row| {
                let capability_ref_json: String = row.get(3)?;
                let capability_ref: RuntimeCapabilityRef =
                    serde_json::from_str(&capability_ref_json)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?;
                let active_activation_count: i64 = row.get(8)?;
                let active_activation_count = u64::try_from(active_activation_count)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                Ok(RuntimeCapabilityHostRecord {
                    host_instance_id: row.get(0)?,
                    runtime_id: row.get(1)?,
                    runtime_incarnation_id: row.get(2)?,
                    capability_ref,
                    hosting_mode: row.get(4)?,
                    sharing_policy: row.get(5)?,
                    state: row.get(6)?,
                    health: row.get(7)?,
                    active_activation_count,
                    observed_at: row.get(9)?,
                    expires_at: row.get(10)?,
                })
            },
        )
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    drop(statement);
    transaction.commit().map_err(map_database_error)?;
    Ok(hosts)
}

fn workspace_owner_active(
    connection: &Connection,
    owner: &str,
    workspace_id: &str,
) -> Result<(), StoreError> {
    let valid: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspaces WHERE workspace_id = ?1 AND owner_principal_id = ?2 AND status = 'ACTIVE')",
        params![workspace_id, owner], |row| row.get(0),
    ).map_err(map_database_error)?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::NotFound)
    }
}

fn list_agent_profiles(
    connection: &Connection,
    owner: &str,
    workspace_id: &str,
    now: &str,
) -> Result<Vec<AgentProfileViewRecord>, StoreError> {
    workspace_owner_active(connection, owner, workspace_id)?;
    let mut statement = connection.prepare("SELECT agent_profile_id, provider_key, display_name, discovered_at FROM agent_profiles ORDER BY display_name COLLATE NOCASE, agent_profile_id")
        .map_err(map_database_error)?;
    let profiles = statement
        .query_map([], |row| {
            Ok(AgentProfileRecord {
                agent_profile_id: row.get(0)?,
                provider_key: row.get(1)?,
                display_name: row.get(2)?,
                discovered_at: row.get(3)?,
            })
        })
        .map_err(map_database_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_database_error)?;
    let mut result = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let mut endpoint_statement = connection.prepare("SELECT endpoint_id, agent_profile_id, protocol, topology, protocol_version, capabilities_json FROM agent_endpoints WHERE agent_profile_id = ?1 ORDER BY endpoint_id")
            .map_err(map_database_error)?;
        let endpoint_rows = endpoint_statement
            .query_map([&profile.agent_profile_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(map_database_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_database_error)?;
        let mut endpoints = Vec::with_capacity(endpoint_rows.len());
        for (
            endpoint_id,
            agent_profile_id,
            protocol,
            topology,
            protocol_version,
            capabilities_json,
        ) in endpoint_rows
        {
            let endpoint = AgentEndpointRecord {
                endpoint_id: endpoint_id.clone(),
                agent_profile_id,
                protocol,
                topology,
                protocol_version,
                capabilities: serde_json::from_str(&capabilities_json)
                    .map_err(|error| StoreError::Integrity(error.to_string()))?,
            };
            let mut offer_statement = connection.prepare("SELECT o.runtime_id, o.runtime_incarnation_id, o.compatible, o.readiness, o.constraints_json, o.observed_at, o.expires_at FROM runtime_offers o JOIN runtimes r ON r.runtime_id = o.runtime_id AND r.current_incarnation_id = o.runtime_incarnation_id AND r.availability IN ('ONLINE', 'DEGRADED') JOIN runtime_incarnations i ON i.runtime_id = o.runtime_id AND i.runtime_incarnation_id = o.runtime_incarnation_id AND i.recovery_state IN ('READY', 'DEGRADED') JOIN runtime_workspace_bindings rwb ON rwb.runtime_id = o.runtime_id AND rwb.workspace_id = ?1 AND rwb.status = 'ACTIVE' AND EXISTS (SELECT 1 FROM json_each(rwb.roles_json) role WHERE role.value = 'EXECUTOR') JOIN agent_endpoint_bindings eb ON eb.endpoint_id = o.offer_ref AND eb.runtime_id = o.runtime_id AND eb.runtime_incarnation_id = o.runtime_incarnation_id WHERE o.offer_kind = 'AGENT_ENDPOINT' AND o.offer_ref = ?2 AND julianday(o.observed_at) <= julianday(?3) AND julianday(o.expires_at) > julianday(?3) AND (eb.expires_at IS NULL OR julianday(eb.expires_at) > julianday(?3)) ORDER BY o.runtime_id")
                .map_err(map_database_error)?;
            let offers = offer_statement
                .query_map(params![workspace_id, endpoint_id, now], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)? != 0,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                })
                .map_err(map_database_error)?
                .map(|row| {
                    let (
                        runtime_id,
                        runtime_incarnation_id,
                        compatible,
                        readiness,
                        constraints_json,
                        observed_at,
                        expires_at,
                    ) = row.map_err(map_database_error)?;
                    Ok(RuntimeOfferRecord {
                        runtime_id,
                        runtime_incarnation_id,
                        offer_kind: "AGENT_ENDPOINT".to_owned(),
                        offer_ref: endpoint_id.clone(),
                        compatible,
                        readiness,
                        constraints: serde_json::from_str(&constraints_json)
                            .map_err(|error| StoreError::Integrity(error.to_string()))?,
                        observed_at,
                        expires_at,
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            endpoints.push(AgentEndpointViewRecord { endpoint, offers });
        }
        result.push(AgentProfileViewRecord { profile, endpoints });
    }
    Ok(result)
}

fn endpoint_supports_features(endpoint: &AgentEndpointRecord, policy: &Value) -> bool {
    let required = policy
        .get("required_features")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    required.iter().all(|feature| {
        let Some(feature) = feature.as_str() else {
            return false;
        };
        let mut current = &endpoint.capabilities;
        for part in feature.split('.') {
            let Some(next) = current.get(part) else {
                return false;
            };
            current = next;
        }
        current.as_bool() == Some(true)
    })
}

