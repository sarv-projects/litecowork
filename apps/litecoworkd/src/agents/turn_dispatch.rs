//! Registry-selected Conversation turn dispatch selection (001-T33 / A-127).
//!
//! Resolves an exact AgentModule + fresh descriptor digest before any native
//! process spawn. OpenCode v2 HTTP/SSE remains one selected route; foreign or
//! stale modules fail closed. A fixture module proves `AgentAdapter` selection
//! without invoking ACP or OpenCode.

use std::time::SystemTime;

use super::control_descriptor::AgentControlDescriptor;
use super::module_registry::{
    AgentModuleRegistry, ModuleSupportAssessment, OperatingArchitecture, OperatingSystem,
};
use super::modules::acp_providers;
#[cfg(test)]
use super::modules::fixture_turn;
use super::modules::opencode;
use super::native_provider::NativeProviderKey;

/// Exact dispatch route selected by registry identity (never a brand substring).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TurnDispatchKind {
    OpenCodeHttpV2_0_32,
    AcpClaudeAgentSdk,
    AcpCodexAppServer,
    CodexAppServerNative,
    AcpDevin,
    AcpAntigravity,
    #[cfg(test)]
    FixtureTurn,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TurnDispatchSelection {
    pub module_id: String,
    pub module_version: String,
    pub registry_agent_id: String,
    pub descriptor_digest: String,
    pub kind: TurnDispatchKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TurnDispatchRefuse {
    /// No trusted module claims this registry/provider identity.
    NoAdapter,
    /// Module exists but descriptor API is incompatible with the host.
    NoCompatibleDescriptor,
    /// Module exists but OS/arch is unsupported on this Runtime.
    UnsupportedRuntime,
    /// Module matched but no unexpired sealed descriptor is available.
    DescriptorUnavailable,
    /// Stored descriptor failed validation or digest/freshness checks.
    DescriptorStaleOrInvalid,
    /// Ambiguous registry match (programming/config error).
    AmbiguousMatch,
    /// Lookup inputs were invalid.
    InvalidLookup,
    /// Requested session control is not declared by the sealed descriptor.
    UnsupportedSessionControl,
    /// Requested input modality is not declared by the sealed descriptor.
    UnsupportedInputModality,
    /// Requested concurrent session count exceeds the sealed descriptor limit.
    UnsupportedConcurrency,
    /// Requested output/reporting mode is not declared by the sealed descriptor.
    UnsupportedOutputMode,
}

impl TurnDispatchRefuse {
    pub(crate) fn reason_code(self) -> &'static str {
        match self {
            Self::NoAdapter => "AGENT_MODULE_UNAVAILABLE",
            Self::NoCompatibleDescriptor => "AGENT_DESCRIPTOR_API_INCOMPATIBLE",
            Self::UnsupportedRuntime => "AGENT_MODULE_UNSUPPORTED_RUNTIME",
            Self::DescriptorUnavailable => "AGENT_DESCRIPTOR_UNAVAILABLE",
            Self::DescriptorStaleOrInvalid => "AGENT_DESCRIPTOR_STALE",
            Self::AmbiguousMatch => "AGENT_MODULE_AMBIGUOUS",
            Self::InvalidLookup => "AGENT_MODULE_LOOKUP_INVALID",
            Self::UnsupportedSessionControl => "AGENT_CAPABILITY_SESSION_UNSUPPORTED",
            Self::UnsupportedInputModality => "AGENT_CAPABILITY_INPUT_UNSUPPORTED",
            Self::UnsupportedConcurrency => "AGENT_CAPABILITY_CONCURRENCY_UNSUPPORTED",
            Self::UnsupportedOutputMode => "AGENT_CAPABILITY_OUTPUT_UNSUPPORTED",
        }
    }
}

/// Capability modes a Conversation turn may request before native spawn.
///
/// Ordinary text Send uses [`TurnCapabilityRequest::ordinary_text`]. Any true
/// flag must be declared by the sealed descriptor or dispatch refuses closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TurnCapabilityRequest {
    pub resume: bool,
    pub steer: bool,
    pub interrupt: bool,
    pub cancel: bool,
    pub fork: bool,
    pub model_switch: bool,
    pub image_input: bool,
    pub file_input: bool,
    pub resource_input: bool,
    pub tool_call_output: bool,
    pub plan_output: bool,
    /// Total concurrent native sessions requested for this Workspace binding.
    /// `1` is the ordinary single-session Conversation turn.
    pub concurrent_sessions: u32,
}

impl TurnCapabilityRequest {
    /// Default Conversation Send: text only, one session, no steer/fork/resume.
    pub(crate) const fn ordinary_text() -> Self {
        Self {
            resume: false,
            steer: false,
            interrupt: false,
            cancel: false,
            fork: false,
            model_switch: false,
            image_input: false,
            file_input: false,
            resource_input: false,
            tool_call_output: false,
            plan_output: false,
            concurrent_sessions: 1,
        }
    }
}

/// Refuse turn modes the sealed descriptor does not declare (001-T33 matrix).
pub(crate) fn refuse_unsupported_turn_capabilities(
    descriptor: &AgentControlDescriptor,
    request: &TurnCapabilityRequest,
) -> Result<(), TurnDispatchRefuse> {
    let session = &descriptor.capabilities.session;
    if (request.resume && !session.resume)
        || (request.steer && !session.steer)
        || (request.interrupt && !session.interrupt)
        || (request.cancel && !session.cancel)
        || (request.fork && !session.fork)
        || (request.model_switch
            && matches!(
                session.model_switch,
                super::control_descriptor::ModelSwitchCapability::Unsupported
            ))
    {
        return Err(TurnDispatchRefuse::UnsupportedSessionControl);
    }

    let input = &descriptor.capabilities.input;
    if (request.image_input && !input.image)
        || (request.file_input && !input.file)
        || (request.resource_input && !input.resources)
    {
        return Err(TurnDispatchRefuse::UnsupportedInputModality);
    }

    let reporting = &descriptor.capabilities.reporting;
    if (request.tool_call_output && !reporting.tool_calls)
        || (request.plan_output && !reporting.plan)
    {
        return Err(TurnDispatchRefuse::UnsupportedOutputMode);
    }

    if request.concurrent_sessions == 0 {
        return Err(TurnDispatchRefuse::InvalidLookup);
    }
    match descriptor.capabilities.limits.max_concurrent_sessions {
        None if request.concurrent_sessions > 1 => {
            Err(TurnDispatchRefuse::UnsupportedConcurrency)
        }
        Some(max) if request.concurrent_sessions > max => {
            Err(TurnDispatchRefuse::UnsupportedConcurrency)
        }
        _ => Ok(()),
    }
}

/// Map a stored profile provider key to the registry agent id the module claims.
fn registry_agent_id_for_provider(provider_key: &str) -> Option<&'static str> {
    #[cfg(test)]
    if provider_key == fixture_turn::FIXTURE_REGISTRY_AGENT_ID {
        return Some(fixture_turn::FIXTURE_REGISTRY_AGENT_ID);
    }
    match NativeProviderKey::from_profile_key(provider_key)? {
        NativeProviderKey::OpenCode => Some(opencode::OPENCODE_REGISTRY_AGENT_ID),
        NativeProviderKey::ClaudeCode => Some(acp_providers::CLAUDE_AGENT_SDK_REGISTRY_AGENT_ID),
        NativeProviderKey::Codex => Some(acp_providers::CODEX_ACP_REGISTRY_AGENT_ID),
        NativeProviderKey::Devin => Some(acp_providers::DEVIN_ACP_REGISTRY_AGENT_ID),
        NativeProviderKey::Antigravity => Some(acp_providers::ANTIGRAVITY_ACP_REGISTRY_AGENT_ID),
    }
}

fn dispatch_kind_for_module(module_id: &str) -> Option<TurnDispatchKind> {
    if module_id == opencode::OPENCODE_MODULE_ID {
        return Some(TurnDispatchKind::OpenCodeHttpV2_0_32);
    }
    if module_id == acp_providers::CLAUDE_AGENT_SDK_MODULE_ID {
        return Some(TurnDispatchKind::AcpClaudeAgentSdk);
    }
    if module_id == acp_providers::CODEX_ACP_MODULE_ID {
        return Some(TurnDispatchKind::AcpCodexAppServer);
    }
    if module_id == acp_providers::CODEX_APP_SERVER_MODULE_ID {
        return Some(TurnDispatchKind::CodexAppServerNative);
    }
    if module_id == acp_providers::DEVIN_ACP_MODULE_ID {
        return Some(TurnDispatchKind::AcpDevin);
    }
    if module_id == acp_providers::ANTIGRAVITY_ACP_MODULE_ID {
        return Some(TurnDispatchKind::AcpAntigravity);
    }
    #[cfg(test)]
    if module_id == fixture_turn::FIXTURE_MODULE_ID {
        return Some(TurnDispatchKind::FixtureTurn);
    }
    None
}

fn host_os_arch() -> (OperatingSystem, OperatingArchitecture) {
    let os = if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else if cfg!(target_os = "macos") {
        OperatingSystem::Macos
    } else {
        OperatingSystem::Linux
    };
    let arch = if cfg!(target_arch = "aarch64") {
        OperatingArchitecture::Aarch64
    } else {
        OperatingArchitecture::X86_64
    };
    (os, arch)
}

/// Resolve the exact module + fresh descriptor for a Conversation turn.
pub(crate) fn resolve_turn_dispatch_selection(
    registry: &AgentModuleRegistry,
    provider_key: &str,
    host_descriptor_api_version: u32,
    os: OperatingSystem,
    architecture: OperatingArchitecture,
    descriptor: Option<&AgentControlDescriptor>,
    now: SystemTime,
) -> Result<TurnDispatchSelection, TurnDispatchRefuse> {
    let Some(registry_agent_id) = registry_agent_id_for_provider(provider_key) else {
        return Err(TurnDispatchRefuse::NoAdapter);
    };

    match registry.assess_registry_agent(
        registry_agent_id,
        os,
        architecture,
        host_descriptor_api_version,
    ) {
        Ok(ModuleSupportAssessment::Supported) => {}
        Ok(ModuleSupportAssessment::NoAdapter) => return Err(TurnDispatchRefuse::NoAdapter),
        Ok(ModuleSupportAssessment::NoCompatibleDescriptor) => {
            return Err(TurnDispatchRefuse::NoCompatibleDescriptor);
        }
        Ok(ModuleSupportAssessment::UnsupportedRuntime) => {
            return Err(TurnDispatchRefuse::UnsupportedRuntime);
        }
        Err(_) => return Err(TurnDispatchRefuse::InvalidLookup),
    }

    let manifest = registry
        .match_registry_agent(
            registry_agent_id,
            os,
            architecture,
            host_descriptor_api_version,
        )
        .map_err(|_| TurnDispatchRefuse::AmbiguousMatch)?
        .ok_or(TurnDispatchRefuse::NoAdapter)?;

    let kind = dispatch_kind_for_module(&manifest.module_id).ok_or(TurnDispatchRefuse::NoAdapter)?;

    let descriptor = descriptor.ok_or(TurnDispatchRefuse::DescriptorUnavailable)?;
    if descriptor.validate().is_err() || !descriptor.is_fresh_at(now) {
        return Err(TurnDispatchRefuse::DescriptorStaleOrInvalid);
    }
    if descriptor.module_id != manifest.module_id
        || descriptor.module_version != manifest.module_version
        || descriptor.registry_agent_id != registry_agent_id
    {
        return Err(TurnDispatchRefuse::DescriptorStaleOrInvalid);
    }
    let expected = descriptor
        .computed_digest()
        .map_err(|_| TurnDispatchRefuse::DescriptorStaleOrInvalid)?;
    if descriptor.descriptor_digest != expected {
        return Err(TurnDispatchRefuse::DescriptorStaleOrInvalid);
    }

    Ok(TurnDispatchSelection {
        module_id: manifest.module_id.clone(),
        module_version: manifest.module_version.clone(),
        registry_agent_id: registry_agent_id.to_owned(),
        descriptor_digest: descriptor.descriptor_digest.clone(),
        kind,
    })
}

/// Production helper: OS/arch from the compile target and the default registry.
pub(crate) fn resolve_production_turn_dispatch(
    provider_key: &str,
    descriptor: Option<&AgentControlDescriptor>,
    now: SystemTime,
) -> Result<TurnDispatchSelection, TurnDispatchRefuse> {
    let (os, arch) = host_os_arch();
    resolve_turn_dispatch_selection(
        &super::modules::default_module_registry(),
        provider_key,
        1,
        os,
        arch,
        descriptor,
        now,
    )
}

/// Digest pinned onto a STARTING Conversation AgentSession (001-T33).
///
/// Returns `None` only when the selection digest is empty (should never happen
/// for a validated sealed descriptor). Callers must refuse STARTING without a pin.
pub(crate) fn starting_session_harness_digest(
    selection: &TurnDispatchSelection,
) -> Option<String> {
    let digest = selection.descriptor_digest.trim();
    if digest.is_empty() {
        None
    } else {
        Some(digest.to_owned())
    }
}

#[cfg(test)]
pub(crate) mod fixture_adapter {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    use crate::agents::adapter::{
        AdapterCapability, AdapterVersionInfo, AgentAdapter, StreamBudget, TurnFailure,
        TurnObservation,
    };
    use storage_core::conversation::ConversationContextPackage;

    /// In-memory AgentAdapter for fixture-module dispatch proofs (no ACP/OpenCode).
    #[derive(Debug, Default)]
    pub(crate) struct FixtureTurnAdapter {
        session: Option<String>,
        cancelled: bool,
    }

    impl FixtureTurnAdapter {
        pub(crate) fn new() -> Self {
            Self::default()
        }
    }

    impl AgentAdapter for FixtureTurnAdapter {
        fn probe_version(&mut self) -> Result<AdapterVersionInfo, TurnFailure> {
            Ok(AdapterVersionInfo {
                adapter_version: fixture_turn::FIXTURE_MODULE_VERSION.to_owned(),
                harness_version: Some(fixture_turn::FIXTURE_MODULE_VERSION.to_owned()),
                capabilities: vec![AdapterCapability::Interrupt],
            })
        }

        fn create_session(&mut self, _workspace_directory: &Path) -> Result<String, TurnFailure> {
            let id = "fixture-session-1".to_owned();
            self.session = Some(id.clone());
            Ok(id)
        }

        fn send_context(
            &mut self,
            native_session_id: &str,
            _native_message_id: &str,
            _context: &ConversationContextPackage,
        ) -> Result<(), TurnFailure> {
            if self.session.as_deref() != Some(native_session_id) {
                return Err(TurnFailure::Transport);
            }
            Ok(())
        }

        fn drive_turn(
            &mut self,
            native_session_id: &str,
            _budget: StreamBudget,
        ) -> Result<TurnObservation, TurnFailure> {
            if self.session.as_deref() != Some(native_session_id) {
                return Err(TurnFailure::Transport);
            }
            if self.cancelled {
                return Ok(TurnObservation::Stopped);
            }
            Ok(TurnObservation::Completed {
                answer_text: "fixture turn complete".to_owned(),
            })
        }

        fn interrupt(&mut self, native_session_id: &str) -> Result<bool, TurnFailure> {
            if self.session.as_deref() != Some(native_session_id) {
                return Err(TurnFailure::Transport);
            }
            self.cancelled = true;
            Ok(true)
        }

        fn shutdown(&mut self) -> bool {
            self.session = None;
            true
        }
    }

    /// Drive a selected fixture adapter through the AgentAdapter phases (CODE proof).
    pub(crate) fn drive_fixture_turn_adapter(
        adapter: &mut FixtureTurnAdapter,
    ) -> Result<TurnObservation, TurnFailure> {
        adapter.probe_version()?;
        let session = adapter.create_session(Path::new("."))?;
        let context = ConversationContextPackage {
            conversation_id: "conversation-fixture".to_owned(),
            target_agent_binding_id: "binding-fixture".to_owned(),
            through_message_id: "message-fixture".to_owned(),
            messages: vec![],
            omitted_message_count: 0,
        };
        adapter.send_context(&session, "fixture-msg-1", &context)?;
        adapter.drive_turn(
            &session,
            StreamBudget {
                idle_timeout: Duration::from_secs(1),
                poll_interval: Duration::from_millis(50),
                hard_ceiling: Duration::from_secs(5),
                quiescence_timeout: Duration::from_secs(1),
            },
        )
    }
}

#[cfg(test)]
fn sealed_opencode_descriptor(observed_at: &str, expires_at: &str) -> AgentControlDescriptor {
    let mut descriptor: AgentControlDescriptor = serde_json::from_value(serde_json::json!({
        "descriptor_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "descriptor_api_version": 1,
        "registry_agent_id": opencode::OPENCODE_REGISTRY_AGENT_ID,
        "module_id": opencode::OPENCODE_MODULE_ID,
        "module_version": opencode::OPENCODE_MODULE_VERSION,
        "harness_version": opencode::OPENCODE_MODULE_VERSION,
        "protocol_version": opencode::OPENCODE_MODULE_VERSION,
        "installation": {
            "registry_agent_id": opencode::OPENCODE_REGISTRY_AGENT_ID,
            "module_id": opencode::OPENCODE_MODULE_ID,
            "runtime_id": "runtime-1",
            "runtime_incarnation_id": "incarnation-1",
            "state": "INSTALLED",
            "installed_version": opencode::OPENCODE_MODULE_VERSION,
            "available_version": null,
            "installation_source": null,
            "observed_at": observed_at,
            "expires_at": expires_at
        },
        "auth": {
            "state": "UNKNOWN",
            "account_label": null,
            "methods": [],
            "credential_slots": []
        },
        "configuration": {
            "schema_digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "fields": [],
            "native_config_targets": []
        },
        "session_options": null,
        "input_surface": {
            "text": true,
            "images": false,
            "files": false,
            "resources": false,
            "slash_commands": [],
            "reference_kinds": [],
            "supports_command_discovery": false,
            "supports_reference_discovery": false
        },
        "native_surface": {
            "native_config_preserved": true,
            "native_extensions_preserved": true,
            "native_subagents_preserved": true,
            "summary": null
        },
        "capabilities": {
            "protocol": "OPENCODE_SERVER",
            "protocol_version": opencode::OPENCODE_MODULE_VERSION,
            "session": {
                "resume": false,
                "steer": false,
                "interrupt": false,
                "cancel": false,
                "fork": false,
                "model_switch": "UNSUPPORTED"
            },
            "input": {"text": true, "image": false, "file": false, "resources": false},
            "extension": {"mcp_stdio": false, "mcp_http": false, "skills": false, "plugins": false, "dynamic_attach": false},
            "reporting": {"tool_calls": false, "plan": false, "usage": false, "native_subagents": false, "approvals": false},
            "environment": {"cwd": false, "extra_directories": false},
            "limits": {"max_context_hint": null, "max_concurrent_sessions": null},
            "host_instruction_delivery": null
        },
        "observed_at": observed_at,
        "expires_at": expires_at
    }))
    .expect("opencode descriptor schema");
    descriptor.descriptor_digest = descriptor.computed_digest().expect("digest");
    descriptor.validate().expect("validates");
    descriptor
}

#[cfg(test)]
mod agent_turn_dispatch_tests {
    use super::*;
    use crate::agents::adapter::{AgentAdapter, TurnObservation};
    use crate::agents::module_registry::AgentModuleRegistry;
    use time::OffsetDateTime;

    fn registry_with_opencode_and_fixture() -> AgentModuleRegistry {
        let mut registry = AgentModuleRegistry::default();
        registry
            .register(opencode::manifest())
            .expect("opencode registers");
        registry
            .register(acp_providers::claude_agent_sdk_manifest())
            .expect("claude registers");
        registry
            .register(acp_providers::codex_acp_manifest())
            .expect("codex registers");
        registry
            .register(fixture_turn::manifest())
            .expect("fixture registers");
        registry
    }

    fn now_in_window() -> SystemTime {
        OffsetDateTime::parse(
            "2026-11-30T00:30:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .expect("now")
        .into()
    }

    #[test]
    fn agent_turn_dispatch_selects_opencode_module_with_fresh_descriptor() {
        let registry = registry_with_opencode_and_fixture();
        let descriptor = sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        let selection = resolve_turn_dispatch_selection(
            &registry,
            "OPENCODE",
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("selects OpenCode");
        assert_eq!(selection.module_id, opencode::OPENCODE_MODULE_ID);
        assert_eq!(selection.module_version, opencode::OPENCODE_MODULE_VERSION);
        assert_eq!(selection.kind, TurnDispatchKind::OpenCodeHttpV2_0_32);
        assert_eq!(selection.descriptor_digest, descriptor.descriptor_digest);
    }

    #[test]
    fn agent_turn_dispatch_rejects_stale_or_missing_descriptor_before_spawn() {
        let registry = registry_with_opencode_and_fixture();
        assert_eq!(
            resolve_turn_dispatch_selection(
                &registry,
                "OPENCODE",
                1,
                OperatingSystem::Linux,
                OperatingArchitecture::X86_64,
                None,
                now_in_window(),
            ),
            Err(TurnDispatchRefuse::DescriptorUnavailable)
        );

        let mut descriptor =
            sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T00:10:00Z");
        descriptor.installation.expires_at = "2026-11-30T00:10:00Z".to_owned();
        descriptor.descriptor_digest = descriptor.computed_digest().expect("digest");
        assert_eq!(
            resolve_turn_dispatch_selection(
                &registry,
                "OPENCODE",
                1,
                OperatingSystem::Linux,
                OperatingArchitecture::X86_64,
                Some(&descriptor),
                now_in_window(),
            ),
            Err(TurnDispatchRefuse::DescriptorStaleOrInvalid)
        );
    }

    #[test]
    fn agent_turn_dispatch_selects_claude_acp_module_but_leaves_production_gate_to_factory() {
        let registry = registry_with_opencode_and_fixture();
        let descriptor = acp_providers::sealed_claude_descriptor(
            "2026-11-30T00:00:00Z",
            "2026-11-30T01:00:00Z",
        );
        let selection = resolve_turn_dispatch_selection(
            &registry,
            "CLAUDE_CODE",
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("claude module selects");
        assert_eq!(selection.kind, TurnDispatchKind::AcpClaudeAgentSdk);
        assert_eq!(
            selection.module_id,
            acp_providers::CLAUDE_AGENT_SDK_MODULE_ID
        );
    }

    #[test]
    fn agent_turn_dispatch_rejects_foreign_module_or_version_mismatch() {
        let registry = registry_with_opencode_and_fixture();
        // Codex/Claude modules exist, but without a sealed descriptor selection
        // still refuses before any factory/spawn.
        assert_eq!(
            resolve_turn_dispatch_selection(
                &registry,
                "CODEX",
                1,
                OperatingSystem::Linux,
                OperatingArchitecture::X86_64,
                None,
                now_in_window(),
            ),
            Err(TurnDispatchRefuse::DescriptorUnavailable)
        );
        assert_eq!(
            resolve_turn_dispatch_selection(
                &registry,
                "unknown-agent",
                1,
                OperatingSystem::Linux,
                OperatingArchitecture::X86_64,
                None,
                now_in_window(),
            ),
            Err(TurnDispatchRefuse::NoAdapter)
        );
    }

    #[test]
    fn agent_turn_dispatch_rejects_unsupported_runtime() {
        let registry = registry_with_opencode_and_fixture();
        assert_eq!(
            resolve_turn_dispatch_selection(
                &registry,
                "OPENCODE",
                1,
                OperatingSystem::Macos,
                OperatingArchitecture::X86_64,
                None,
                now_in_window(),
            ),
            Err(TurnDispatchRefuse::UnsupportedRuntime)
        );
    }

    #[test]
    fn agent_turn_dispatch_fixture_module_drives_agent_adapter() {
        let registry = registry_with_opencode_and_fixture();
        let descriptor =
            fixture_turn::sealed_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        let selection = resolve_turn_dispatch_selection(
            &registry,
            fixture_turn::FIXTURE_REGISTRY_AGENT_ID,
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("selects fixture");
        assert_eq!(selection.kind, TurnDispatchKind::FixtureTurn);

        let mut adapter = fixture_adapter::FixtureTurnAdapter::new();
        let observation =
            fixture_adapter::drive_fixture_turn_adapter(&mut adapter).expect("fixture drives");
        assert_eq!(
            observation,
            TurnObservation::Completed {
                answer_text: "fixture turn complete".to_owned(),
            }
        );
        assert!(adapter.shutdown());
    }

    #[test]
    fn agent_turn_dispatch_refuse_codes_are_stable() {
        assert_eq!(
            TurnDispatchRefuse::DescriptorUnavailable.reason_code(),
            "AGENT_DESCRIPTOR_UNAVAILABLE"
        );
        assert_eq!(
            TurnDispatchRefuse::NoAdapter.reason_code(),
            "AGENT_MODULE_UNAVAILABLE"
        );
    }

    #[test]
    fn agent_turn_dispatch_pins_harness_descriptor_digest_for_starting_session() {
        let registry = registry_with_opencode_and_fixture();
        let descriptor = sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        let selection = resolve_turn_dispatch_selection(
            &registry,
            "OPENCODE",
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("selects OpenCode");
        let pin = starting_session_harness_digest(&selection).expect("digest pins");
        assert_eq!(pin, descriptor.descriptor_digest);
        assert!(pin.starts_with("sha256:"));
        assert_eq!(pin.len(), 71);
    }

    #[test]
    fn agent_turn_dispatch_ordinary_text_passes_opencode_capability_matrix() {
        let descriptor = sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        refuse_unsupported_turn_capabilities(
            &descriptor,
            &TurnCapabilityRequest::ordinary_text(),
        )
        .expect("ordinary text is within OpenCode declarations");
    }

    #[test]
    fn agent_turn_dispatch_refuses_unsupported_session_permission_and_continuation_modes() {
        let descriptor = sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        for request in [
            TurnCapabilityRequest {
                resume: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                steer: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                interrupt: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                cancel: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                fork: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                model_switch: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
        ] {
            assert_eq!(
                refuse_unsupported_turn_capabilities(&descriptor, &request),
                Err(TurnDispatchRefuse::UnsupportedSessionControl),
                "{request:?}"
            );
        }
        assert_eq!(
            TurnDispatchRefuse::UnsupportedSessionControl.reason_code(),
            "AGENT_CAPABILITY_SESSION_UNSUPPORTED"
        );
    }

    #[test]
    fn agent_turn_dispatch_refuses_unsupported_input_output_and_concurrency_modes() {
        let descriptor = sealed_opencode_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        for request in [
            TurnCapabilityRequest {
                image_input: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                file_input: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                resource_input: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
        ] {
            assert_eq!(
                refuse_unsupported_turn_capabilities(&descriptor, &request),
                Err(TurnDispatchRefuse::UnsupportedInputModality),
                "{request:?}"
            );
        }
        for request in [
            TurnCapabilityRequest {
                tool_call_output: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
            TurnCapabilityRequest {
                plan_output: true,
                ..TurnCapabilityRequest::ordinary_text()
            },
        ] {
            assert_eq!(
                refuse_unsupported_turn_capabilities(&descriptor, &request),
                Err(TurnDispatchRefuse::UnsupportedOutputMode),
                "{request:?}"
            );
        }
        assert_eq!(
            refuse_unsupported_turn_capabilities(
                &descriptor,
                &TurnCapabilityRequest {
                    concurrent_sessions: 2,
                    ..TurnCapabilityRequest::ordinary_text()
                },
            ),
            Err(TurnDispatchRefuse::UnsupportedConcurrency)
        );
        assert_eq!(
            TurnDispatchRefuse::UnsupportedInputModality.reason_code(),
            "AGENT_CAPABILITY_INPUT_UNSUPPORTED"
        );
        assert_eq!(
            TurnDispatchRefuse::UnsupportedOutputMode.reason_code(),
            "AGENT_CAPABILITY_OUTPUT_UNSUPPORTED"
        );
        assert_eq!(
            TurnDispatchRefuse::UnsupportedConcurrency.reason_code(),
            "AGENT_CAPABILITY_CONCURRENCY_UNSUPPORTED"
        );
    }
}
