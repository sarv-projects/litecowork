//! Exact AgentModule → adapter factory selection (002-T20 / 001-T33).
//!
//! Core never picks a transport by brand substring. A fresh
//! [`TurnDispatchSelection`] maps to one factory identity; OpenCode HTTP/SSE
//! remains the only production Conversation dispatch factory. ACP provider
//! modules stay unavailable until their AgentModule route is registered and
//! conformance-gated.

use super::adapter::{AdapterKind, AcpProvider};
use super::turn_dispatch::{TurnDispatchKind, TurnDispatchRefuse, TurnDispatchSelection};

/// Closed factory identity produced by registry selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AdapterFactoryKind {
    /// OpenCode v2 HTTP/SSE adapter (non-ACP, `>= 2.0.32, < 3.0.0`).
    OpenCodeHttpV2_0_32,
    /// Claude Agent SDK ACP bridge. Catalog/factory identity only until a
    /// registered AgentModule + conformance row enable Conversation selection.
    AcpClaudeAgentSdk,
    /// Codex App Server ACP bridge. Same non-production gate as Claude.
    AcpCodexAppServer,
    /// Native OpenAI Codex CLI App Server (`codex app-server`, non-ACP JSON-RPC).
    CodexAppServerNative,
    /// Devin CLI ACP adapter (`devin acp`).
    AcpDevin,
    /// Antigravity CLI ACP adapter (`agy acp`).
    AcpAntigravity,
    /// Test-only fixture that proves `AgentAdapter` object-safe dispatch.
    #[cfg(test)]
    FixtureTurn,
}

impl AdapterFactoryKind {
    /// Stable diagnostic code for unavailable/unsupported factories.
    pub(crate) fn unavailable_reason(self) -> &'static str {
        match self {
            Self::OpenCodeHttpV2_0_32 => "OPENCODE_HTTP_V2_AVAILABLE",
            Self::AcpClaudeAgentSdk => "ACP_CLAUDE_AGENT_SDK_AVAILABLE",
            Self::AcpCodexAppServer => "ACP_CODEX_APP_SERVER_AVAILABLE",
            Self::CodexAppServerNative => "CODEX_APP_SERVER_NATIVE_NOT_PRODUCTION",
            Self::AcpDevin => "ACP_DEVIN_NOT_PRODUCTION",
            Self::AcpAntigravity => "ACP_ANTIGRAVITY_NOT_PRODUCTION",
            #[cfg(test)]
            Self::FixtureTurn => "FIXTURE_TURN_TEST_ONLY",
        }
    }

    /// Production Conversation dispatch may invoke this factory today.
    pub(crate) fn is_production_dispatchable(self) -> bool {
        matches!(
            self,
            Self::OpenCodeHttpV2_0_32 | Self::AcpClaudeAgentSdk | Self::AcpCodexAppServer
        )
    }
}

/// Map an ACP launch-catalog provider to its exact factory identity.
///
/// This does not admit Conversation spawn. Callers must still pass
/// [`require_production_dispatchable`] (or an equivalent conformance gate).
pub(crate) fn factory_for_acp_provider(provider: AcpProvider) -> AdapterFactoryKind {
    match provider {
        AcpProvider::ClaudeAgentSdk => AdapterFactoryKind::AcpClaudeAgentSdk,
        AcpProvider::CodexAppServer => AdapterFactoryKind::AcpCodexAppServer,
        AcpProvider::DevinCli => AdapterFactoryKind::AcpDevin,
        AcpProvider::AntigravityCli => AdapterFactoryKind::AcpAntigravity,
    }
}

/// Map the closed adapter kind table to a factory identity.
pub(crate) fn factory_for_adapter_kind(kind: AdapterKind) -> AdapterFactoryKind {
    match kind {
        AdapterKind::OpenCodeHttpV2_0_32 => AdapterFactoryKind::OpenCodeHttpV2_0_32,
        AdapterKind::AcpClient(provider) => factory_for_acp_provider(provider),
    }
}

/// Map an admitted turn selection to its exact adapter factory.
pub(crate) fn factory_for_selection(
    selection: &TurnDispatchSelection,
) -> Result<AdapterFactoryKind, TurnDispatchRefuse> {
    match selection.kind {
        TurnDispatchKind::OpenCodeHttpV2_0_32 => Ok(AdapterFactoryKind::OpenCodeHttpV2_0_32),
        TurnDispatchKind::AcpClaudeAgentSdk => Ok(AdapterFactoryKind::AcpClaudeAgentSdk),
        TurnDispatchKind::AcpCodexAppServer => Ok(AdapterFactoryKind::AcpCodexAppServer),
        TurnDispatchKind::CodexAppServerNative => Ok(AdapterFactoryKind::CodexAppServerNative),
        TurnDispatchKind::AcpDevin => Ok(AdapterFactoryKind::AcpDevin),
        TurnDispatchKind::AcpAntigravity => Ok(AdapterFactoryKind::AcpAntigravity),
        #[cfg(test)]
        TurnDispatchKind::FixtureTurn => Ok(AdapterFactoryKind::FixtureTurn),
    }
}

/// Production gate: refuse Conversation native spawn unless the factory is the
/// pinned OpenCode HTTP route and the provider conformance matrix admits the
/// module. ACP catalog entries are not dispatch authority.
pub(crate) fn require_production_dispatchable(
    selection: &TurnDispatchSelection,
) -> Result<AdapterFactoryKind, TurnDispatchRefuse> {
    let factory = factory_for_selection(selection)?;
    if factory.is_production_dispatchable()
        && super::provider_conformance::matrix_allows_production_dispatch(&selection.module_id)
    {
        Ok(factory)
    } else {
        Err(TurnDispatchRefuse::NoAdapter)
    }
}

#[cfg(test)]
mod adapter_factory_tests {
    use super::*;
    use crate::agents::adapter::AgentAdapter;
    use crate::agents::module_registry::{
        AgentModuleRegistry, OperatingArchitecture, OperatingSystem,
    };
    use crate::agents::modules::{fixture_turn, opencode};
    use crate::agents::turn_dispatch::{
        TurnDispatchKind, resolve_turn_dispatch_selection, starting_session_harness_digest,
    };
    use crate::agents::turn_dispatch::fixture_adapter::FixtureTurnAdapter;
    use time::OffsetDateTime;

    fn registry() -> AgentModuleRegistry {
        let mut registry = AgentModuleRegistry::default();
        registry
            .register(opencode::manifest())
            .expect("opencode registers");
        registry
            .register(crate::agents::modules::acp_providers::claude_agent_sdk_manifest())
            .expect("claude registers");
        registry
            .register(crate::agents::modules::acp_providers::codex_acp_manifest())
            .expect("codex registers");
        registry
            .register(fixture_turn::manifest())
            .expect("fixture registers");
        registry
    }

    fn now_in_window() -> std::time::SystemTime {
        OffsetDateTime::parse(
            "2026-11-30T00:30:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .expect("now")
        .into()
    }

    fn sealed_opencode() -> crate::agents::control_descriptor::AgentControlDescriptor {
        let mut descriptor: crate::agents::control_descriptor::AgentControlDescriptor =
            serde_json::from_value(serde_json::json!({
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
                    "observed_at": "2026-11-30T00:00:00Z",
                    "expires_at": "2026-11-30T01:00:00Z"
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
                "observed_at": "2026-11-30T00:00:00Z",
                "expires_at": "2026-11-30T01:00:00Z"
            }))
            .expect("schema");
        descriptor.descriptor_digest = descriptor.computed_digest().expect("digest");
        descriptor
    }

    #[test]
    fn adapter_factory_maps_opencode_selection_to_production_http_factory() {
        let descriptor = sealed_opencode();
        let selection = resolve_turn_dispatch_selection(
            &registry(),
            "OPENCODE",
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("selects");
        let factory = require_production_dispatchable(&selection).expect("production");
        assert_eq!(factory, AdapterFactoryKind::OpenCodeHttpV2_0_32);
        assert!(factory.is_production_dispatchable());
        assert_eq!(factory.unavailable_reason(), "OPENCODE_HTTP_V2_AVAILABLE");
        let pin = starting_session_harness_digest(&selection).expect("pin");
        assert_eq!(pin, selection.descriptor_digest);
    }

    #[test]
    fn adapter_factory_fixture_builds_object_safe_agent_adapter() {
        let descriptor =
            fixture_turn::sealed_descriptor("2026-11-30T00:00:00Z", "2026-11-30T01:00:00Z");
        let selection = resolve_turn_dispatch_selection(
            &registry(),
            fixture_turn::FIXTURE_REGISTRY_AGENT_ID,
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("selects fixture");
        let factory = factory_for_selection(&selection).expect("factory");
        assert_eq!(factory, AdapterFactoryKind::FixtureTurn);
        assert!(!factory.is_production_dispatchable());
        assert_eq!(
            require_production_dispatchable(&selection),
            Err(TurnDispatchRefuse::NoAdapter)
        );

        // Object-safety: the fixture adapter is usable behind `dyn AgentAdapter`.
        let mut adapter: Box<dyn AgentAdapter> = Box::new(FixtureTurnAdapter::new());
        let version = adapter.probe_version().expect("probe");
        assert_eq!(version.adapter_version, fixture_turn::FIXTURE_MODULE_VERSION);
        assert!(adapter.shutdown());
    }

    #[test]
    fn adapter_factory_codex_and_claude_select_and_allow_production_dispatch() {
        let descriptor = crate::agents::modules::acp_providers::sealed_codex_descriptor(
            "2026-11-30T00:00:00Z",
            "2026-11-30T01:00:00Z",
        );
        let selection = resolve_turn_dispatch_selection(
            &registry(),
            "CODEX",
            1,
            OperatingSystem::Linux,
            OperatingArchitecture::X86_64,
            Some(&descriptor),
            now_in_window(),
        )
        .expect("codex module selects with sealed descriptor");
        assert_eq!(selection.kind, TurnDispatchKind::AcpCodexAppServer);
        assert_eq!(
            factory_for_selection(&selection).expect("factory"),
            AdapterFactoryKind::AcpCodexAppServer
        );
        assert_eq!(
            require_production_dispatchable(&selection),
            Ok(AdapterFactoryKind::AcpCodexAppServer)
        );
    }

    #[test]
    fn adapter_factory_acp_kinds_enforce_registry_selection_and_conformance_gate() {
        use crate::agents::adapter::{AdapterKind, AcpProvider, acp_launch_catalog};

        assert_eq!(
            factory_for_acp_provider(AcpProvider::ClaudeAgentSdk),
            AdapterFactoryKind::AcpClaudeAgentSdk
        );
        assert_eq!(
            factory_for_adapter_kind(AdapterKind::AcpClient(AcpProvider::CodexAppServer)),
            AdapterFactoryKind::AcpCodexAppServer
        );
        assert!(AdapterFactoryKind::AcpClaudeAgentSdk.is_production_dispatchable());
        assert!(AdapterFactoryKind::AcpCodexAppServer.is_production_dispatchable());
        assert!(!AdapterFactoryKind::AcpDevin.is_production_dispatchable());
        assert!(!AdapterFactoryKind::AcpAntigravity.is_production_dispatchable());
        assert_eq!(
            AdapterFactoryKind::AcpClaudeAgentSdk.unavailable_reason(),
            "ACP_CLAUDE_AGENT_SDK_AVAILABLE"
        );
        assert_eq!(
            AdapterFactoryKind::AcpCodexAppServer.unavailable_reason(),
            "ACP_CODEX_APP_SERVER_AVAILABLE"
        );

        let catalog = acp_launch_catalog();
        assert!(!catalog.is_empty());
        for entry in catalog {
            assert_eq!(
                resolve_turn_dispatch_selection(
                    &registry(),
                    entry.executable_identity,
                    1,
                    OperatingSystem::Linux,
                    OperatingArchitecture::X86_64,
                    None,
                    now_in_window(),
                ),
                Err(TurnDispatchRefuse::NoAdapter),
                "ACP executable identity must not select a Conversation turn"
            );
        }
    }
}
