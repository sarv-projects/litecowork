/// The durable record of one demonstration capture session.
///
/// The session holds the bounded, semantic observation list. It never holds a
/// credential, and the observed values are replaced by typed placeholders when
/// the draft is derived.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DemonstrationSessionRecord {
    pub session_id: String,
    pub workspace_id: String,
    pub environment_id: String,
    /// The Task whose workflow is being demonstrated.
    pub source_task_id: Option<String>,
    /// The Artifact that records the demonstrated result.
    pub source_artifact_id: Option<String>,
    pub status: DemonstrationStatus,
    pub capture_policy: DemonstrationCapturePolicy,
    pub consent: DemonstrationCaptureConsent,
    pub captured_action_count: u32,
    pub captured_trace_bytes: u32,
    pub started_at: String,
    pub completed_at: Option<String>,
    /// The Resource that holds the redacted trace, when one was published.
    pub trace_resource_id: Option<String>,
    /// The proposal this capture converted into.
    pub skill_proposal_id: Option<String>,
    /// The bounded semantic observation list.
    pub actions: Vec<DemonstrationAction>,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

impl DemonstrationSessionRecord {
    /// Validate the session's own shape and the capture policy it is bound to.
    pub fn validate(&self) -> Result<(), SkillGuardError> {
        if !is_valid_identifier(&self.session_id) || !is_valid_identifier(&self.workspace_id) {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if !is_valid_identifier(&self.environment_id) {
            return Err(SkillGuardError::InvalidEnvironment);
        }
        self.capture_policy.validate()?;
        if !self.consent.is_present() {
            return Err(SkillGuardError::CaptureConsentMissing);
        }
        if self.actions.len() > CAPTURE_MAX_POLICY_ACTIONS as usize {
            return Err(SkillGuardError::TooManyActions);
        }
        Ok(())
    }

    /// The bounded trace this session observed.
    pub fn trace(&self) -> DemonstrationTrace {
        DemonstrationTrace {
            actions: self.actions.clone(),
            trace_bytes: self.captured_trace_bytes,
            started_at: self.started_at.clone(),
            ended_at: self
                .completed_at
                .clone()
                .unwrap_or_else(|| self.updated_at.clone()),
        }
    }
}

/// Why one capture action was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureRefusal {
    /// The policy's action count was reached; recording stopped.
    ActionCapReached,
    /// The policy's trace byte budget was reached; recording stopped.
    TraceCapReached,
    /// The policy's duration was reached; recording stopped.
    DurationReached,
    /// A sensitive region was detected and the policy pauses on detection.
    SensitiveRegionPaused,
    /// The capture is not currently recording.
    NotCapturing,
    /// The capture environment does not match the session.
    EnvironmentMismatch,
}

/// The outcome of appending one observation to a capture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CaptureDecision {
    /// The observation was appended.
    Recorded { action_count: u32, trace_bytes: u32 },
    /// The observation was appended with its sensitive fields omitted.
    ///
    /// The `OMIT_SENSITIVE_FIELDS` policy keeps recording the semantic step
    /// while dropping the observed value and the pointer hint.
    RecordedWithSensitiveFieldsOmitted { action_count: u32, trace_bytes: u32 },
    /// The observation was refused; the reason is recorded.
    Refused { reason: CaptureRefusal },
}

/// Decide whether one observation may be appended to a capture.
///
/// The caps stop recording rather than truncating silently, and a sensitive
/// region follows the immutable policy.
#[allow(clippy::too_many_arguments)] // One explicit bound per capture counter; grouping them would hide which cap refused the append.
pub fn evaluate_capture_append(
    policy: &DemonstrationCapturePolicy,
    status: DemonstrationStatus,
    environment_id: &str,
    session_environment_id: &str,
    action_count: u32,
    trace_bytes: u32,
    elapsed_ms: u64,
    action: &DemonstrationAction,
) -> CaptureDecision {
    if status != DemonstrationStatus::Capturing {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::NotCapturing,
        };
    }
    if environment_id != session_environment_id {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::EnvironmentMismatch,
        };
    }
    if action.sensitive && policy.sensitive_region_policy == SensitiveRegionPolicy::PauseOnDetection
    {
        // The capture stops here. The caller pauses the session durably and
        // waits for an explicit owner resume.
        return CaptureDecision::Refused {
            reason: CaptureRefusal::SensitiveRegionPaused,
        };
    }
    if action_count >= policy.max_actions {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::ActionCapReached,
        };
    }
    if trace_bytes >= policy.max_trace_bytes {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::TraceCapReached,
        };
    }
    if elapsed_ms >= u64::from(policy.max_duration_ms) {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::DurationReached,
        };
    }
    let omit_sensitive_fields = action.sensitive;
    let observation = if omit_sensitive_fields {
        action.without_sensitive_fields()
    } else {
        action.clone()
    };
    let observation_bytes = observation.trace_bytes();
    if trace_bytes.saturating_add(observation_bytes) > policy.max_trace_bytes {
        return CaptureDecision::Refused {
            reason: CaptureRefusal::TraceCapReached,
        };
    }
    let action_count = action_count + 1;
    let trace_bytes = trace_bytes.saturating_add(observation_bytes);
    if omit_sensitive_fields {
        CaptureDecision::RecordedWithSensitiveFieldsOmitted {
            action_count,
            trace_bytes,
        }
    } else {
        CaptureDecision::Recorded {
            action_count,
            trace_bytes,
        }
    }
}

/// The redacted draft one completed capture produced.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillProposalDraft {
    pub title: String,
    pub summary: String,
    /// The redacted procedure body. Secret bytes are already removed.
    pub body: String,
    pub placeholders: Vec<SkillPlaceholder>,
    pub declared_capabilities: Vec<String>,
    pub redaction: SkillRedactionSummary,
}

/// Derive a reviewable draft from a completed capture.
///
/// The procedure is reconstructed from semantic actions, never from raw
/// coordinates. Observed values are replaced by typed placeholders, and the
/// reconstructed body is scanned by the shared deterministic redactor. A body
/// that still carries forbidden material produces a failed redaction summary
/// and the caller must not store it.
pub fn derive_skill_proposal_draft(
    trace: &DemonstrationTrace,
    policy: &DemonstrationCapturePolicy,
    title: &str,
) -> SkillProposalDraft {
    let mut body = String::new();
    let mut placeholders: Vec<SkillPlaceholder> = Vec::new();
    let mut declared_capabilities: Vec<String> = Vec::new();
    let mut counters: Vec<(SkillPlaceholderKind, usize)> = Vec::new();
    for action in &trace.actions {
        if action.sensitive {
            continue;
        }
        body.push_str(&action.kind);
        body.push(' ');
        body.push_str(&action.target);
        if let Some(value) = action.value.as_deref()
            && !value.is_empty()
        {
            let kind = classify_placeholder_value(value);
            let index = match counters.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, count)) => {
                    *count += 1;
                    *count
                }
                None => {
                    counters.push((kind, 1));
                    1
                }
            };
            let name = format!("{}_{}", kind.as_str(), index);
            if !placeholders.iter().any(|existing| existing.name == name) {
                placeholders.push(SkillPlaceholder {
                    name,
                    kind,
                    sample: None,
                });
            }
            body.push_str(&format!(" [{}]", kind.as_str()));
        }
        body.push('\n');
        if !action.kind.is_empty()
            && !declared_capabilities
                .iter()
                .any(|capability| capability == &action.kind)
        {
            declared_capabilities.push(action.kind.clone());
        }
    }
    let report = redact_sensitive_content(&body);
    let status = if report.has_forbidden_content() {
        SkillRedactionStatus::Failed
    } else {
        SkillRedactionStatus::Passed
    };
    let mut finding_codes: Vec<String> = Vec::new();
    for finding in &report.findings {
        let code = finding.kind.as_str().to_owned();
        if !finding_codes.contains(&code) {
            finding_codes.push(code);
        }
    }
    SkillProposalDraft {
        title: title.to_owned(),
        summary: format!(
            "{} step demonstration captured under a {}/{} policy",
            trace.actions.len(),
            policy.allowed_environment_class,
            policy.sensitive_region_policy.as_str()
        ),
        body: report.redacted_text,
        placeholders,
        declared_capabilities,
        redaction: SkillRedactionSummary {
            status,
            redacted_spans: report.findings.len() as u32,
            finding_codes,
            redacted_digest: String::new(),
        },
    }
}

/// Classify one observed value into the typed placeholder that replaces it.
///
/// The classification only decides the placeholder *type*. The original value is
/// never kept, so a wrong classification cannot leak it.
fn classify_placeholder_value(value: &str) -> SkillPlaceholderKind {
    let lowered = value.trim().to_ascii_lowercase();
    if lowered.starts_with("https://") || lowered.starts_with("http://") {
        return SkillPlaceholderKind::Url;
    }
    if value.contains('/') || value.contains('\\') {
        return SkillPlaceholderKind::Path;
    }
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return SkillPlaceholderKind::Identifier;
    }
    SkillPlaceholderKind::Literal
}

// ---------------------------------------------------------------------------
// MCP App sandbox
// ---------------------------------------------------------------------------

/// The CSP domains an MCP App declared.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppCsp {
    /// Exact origins the App may connect to.
    pub connect_domains: Vec<String>,
    /// Exact origins the App may load resources from.
    pub resource_domains: Vec<String>,
}

/// The policy LiteCowork applies to one embedded MCP App frame.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppFramePolicy {
    pub frame_id: String,
    pub workspace_id: String,
    /// Host-authenticated MCP server identity.
    pub server_identity: String,
    /// The exact `ui://` resource URI.
    pub resource_uri: String,
    /// Digest computed over the fetched App bytes.
    pub content_digest: String,
    pub package_version: Option<String>,
    /// The exact origin the App frame is served from.
    pub origin: String,
    pub csp: McpAppCsp,
    /// Optional Task scope for the frame.
    pub task_id: Option<String>,
    /// The frame is torn down at this instant.
    pub expires_at: String,
}

/// The host-owned descriptor an embedded App frame is rendered from.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppFrameDescriptor {
    pub frame_id: String,
    pub origin: String,
    /// The iframe `sandbox` attribute. Never `allow-same-origin`.
    pub sandbox: Vec<String>,
    /// The computed Content-Security-Policy value.
    pub csp: String,
    pub connect_domains: Vec<String>,
    pub resource_domains: Vec<String>,
    /// The only bridge methods the App may call.
    pub bridge_methods: Vec<String>,
    pub server_identity: String,
    pub resource_uri: String,
    pub content_digest: String,
    pub package_version: Option<String>,
    pub task_id: Option<String>,
    pub expires_at: String,
}

/// The durable record of one host-issued MCP App frame.
///
/// The record keeps the host-issued nonce next to the frame descriptor. The
/// nonce is bound to exactly one frame instance, so a message replayed from a
/// torn-down frame is refused even when its origin still matches. The nonce
/// never appears in a catalog row, an event payload, or an invocation.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppFrameRecord {
    pub frame_id: String,
    pub workspace_id: String,
    pub descriptor: McpAppFrameDescriptor,
    /// The host-issued per-frame nonce.
    pub nonce: String,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

impl McpAppFrameRecord {
    /// Validate the record's own shape.
    pub fn validate(&self) -> Result<(), SkillGuardError> {
        if !is_valid_identifier(&self.frame_id) || !is_valid_identifier(&self.workspace_id) {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if self.nonce.is_empty() || self.nonce.len() > 256 {
            return Err(SkillGuardError::EmptyIdentifier);
        }
        if self.descriptor.frame_id != self.frame_id {
            return Err(SkillGuardError::AppFrameUnknown);
        }
        Ok(())
    }
}

/// Bridge methods an App may call. Everything else is refused.
pub const APP_BRIDGE_METHODS: [&str; 4] = [
    "tool.invoke",
    "resource.read",
    "navigation.request",
    "app.ready",
];

/// Credential-shaped keys an App may never send through the bridge.
const APP_CREDENTIAL_KEYS: [&str; 12] = [
    "authorization",
    "access_token",
    "accesstoken",
    "api_key",
    "apikey",
    "client_secret",
    "cookie",
    "credential",
    "credentials",
    "password",
    "refresh_token",
    "secret",
];

/// Build the host-owned descriptor for one embedded MCP App frame.
///
/// The sandbox permits scripts for the AppBridge and nothing else. The CSP
/// applies `default-src 'none'` and only the exact declared domains; when a
/// declaration is absent or invalid, every external connection and resource is
/// blocked and the host never invents a fallback domain.
pub fn build_app_frame(
    policy: &McpAppFramePolicy,
) -> Result<McpAppFrameDescriptor, SkillGuardError> {
    if !is_valid_identifier(&policy.frame_id) || !is_valid_identifier(&policy.workspace_id) {
        return Err(SkillGuardError::EmptyIdentifier);
    }
    if !is_valid_identifier(&policy.server_identity) {
        return Err(SkillGuardError::EmptyIdentifier);
    }
    if !is_valid_uri(&policy.resource_uri) {
        return Err(SkillGuardError::InvalidUri);
    }
    if !is_sha256_digest(&policy.content_digest) {
        return Err(SkillGuardError::InvalidDigest);
    }
    if !is_valid_uri(&policy.origin) {
        return Err(SkillGuardError::InvalidUri);
    }
    let connect_domains = validate_csp_domains(&policy.csp.connect_domains)?;
    let resource_domains = validate_csp_domains(&policy.csp.resource_domains)?;
    let mut csp = String::from("default-src 'none'");
    if !connect_domains.is_empty() {
        csp.push_str("; connect-src ");
        csp.push_str(&connect_domains.join(" "));
    }
    if !resource_domains.is_empty() {
        let joined = resource_domains.join(" ");
        for directive in ["img-src", "style-src", "font-src", "media-src", "script-src"] {
            csp.push_str("; ");
            csp.push_str(directive);
            csp.push(' ');
            csp.push_str(&joined);
        }
    }
    Ok(McpAppFrameDescriptor {
        frame_id: policy.frame_id.clone(),
        origin: policy.origin.clone(),
        sandbox: vec!["allow-scripts".to_owned()],
        csp,
        connect_domains,
        resource_domains,
        bridge_methods: APP_BRIDGE_METHODS
            .iter()
            .map(|value| (*value).to_owned())
            .collect(),
        server_identity: policy.server_identity.clone(),
        resource_uri: policy.resource_uri.clone(),
        content_digest: policy.content_digest.clone(),
        package_version: policy.package_version.clone(),
        task_id: policy.task_id.clone(),
        expires_at: policy.expires_at.clone(),
    })
}

fn validate_csp_domains(domains: &[String]) -> Result<Vec<String>, SkillGuardError> {
    let mut result: Vec<String> = Vec::with_capacity(domains.len());
    for domain in domains {
        if domain.is_empty() || domain.len() > APP_CSP_DOMAIN_MAX_BYTES {
            return Err(SkillGuardError::AppCspDomainInvalid);
        }
        if !is_valid_uri(domain) {
            return Err(SkillGuardError::AppCspDomainInvalid);
        }
        if result.iter().any(|existing| existing == domain) {
            return Err(SkillGuardError::AppCspDomainInvalid);
        }
        result.push(domain.clone());
    }
    Ok(result)
}

/// One message an embedded App sent to the host bridge.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppBridgeEnvelope {
    pub frame_id: String,
    /// The origin the message claims to come from.
    pub origin: String,
    /// The host-issued per-frame nonce.
    pub nonce: String,
    pub method: String,
    pub payload: Value,
}

/// An accepted bridge request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct McpAppBridgeRequest {
    pub frame_id: String,
    pub method: String,
    pub payload: Value,
}

/// Validate one App bridge message against the host-owned frame descriptor.
///
/// The App may never steer the host: the origin must match exactly, the nonce
/// must be the host-issued one, the method must be on the allowlist, and the
/// payload may never carry a credential.
pub fn validate_app_bridge_message(
    descriptor: &McpAppFrameDescriptor,
    envelope: &McpAppBridgeEnvelope,
    expected_nonce: &str,
    now: &str,
) -> Result<McpAppBridgeRequest, SkillGuardError> {
    if envelope.frame_id != descriptor.frame_id {
        return Err(SkillGuardError::AppFrameUnknown);
    }
    if descriptor.expires_at.as_str() <= now {
        return Err(SkillGuardError::AppFrameExpired);
    }
    if envelope.origin != descriptor.origin {
        return Err(SkillGuardError::AppOriginMismatch);
    }
    if expected_nonce.is_empty() || envelope.nonce != expected_nonce {
        return Err(SkillGuardError::AppNonceMismatch);
    }
    if !descriptor
        .bridge_methods
        .iter()
        .any(|method| method == &envelope.method)
    {
        return Err(SkillGuardError::AppMethodNotAllowed);
    }
    let payload_bytes =
        serde_json::to_vec(&envelope.payload).map_err(|_| SkillGuardError::AppPayloadTooLarge)?;
    if payload_bytes.len() > APP_BRIDGE_MAX_PAYLOAD_BYTES {
        return Err(SkillGuardError::AppPayloadTooLarge);
    }
    if payload_carries_credential(&envelope.payload) {
        return Err(SkillGuardError::AppCredentialInPayload);
    }
    Ok(McpAppBridgeRequest {
        frame_id: descriptor.frame_id.clone(),
        method: envelope.method.clone(),
        payload: envelope.payload.clone(),
    })
}

fn payload_carries_credential(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            let normalized = key.to_ascii_lowercase();
            APP_CREDENTIAL_KEYS
                .iter()
                .any(|candidate| normalized == *candidate)
                || payload_carries_credential(child)
        }),
        Value::Array(items) => items.iter().any(payload_carries_credential),
        _ => false,
    }
}

include!("../skill_tests.rs");
