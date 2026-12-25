//! Per-provider Conversation conformance matrix (002-T20 / A-127/A-128).
//!
//! Rows record what LiteCowork has proven for each exact AgentModule route.
//! A catalog entry, ACP handshake, or fixture AgentAdapter is never treated as
//! production Conversation dispatch qualification. Evidence labels match
//! AGENTS.md: CODE / INTEGRATED / QUALIFIED, plus UNPROVEN.

use super::adapter_factory::AdapterFactoryKind;
use super::modules::{acp_providers, opencode};

/// Evidence level for one conformance dimension.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ConformanceEvidence {
    /// Unit/fixture exercised at an identified revision.
    Code,
    /// Real native provider/harness path works with persisted product path.
    Integrated,
    /// Exact OS/build/provider/auth route has CODE+SYSTEM+USER evidence.
    Qualified,
    /// Dimension is declared but not proven for this module.
    Unproven,
}

/// Closed set of conformance dimensions T20 requires per module route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProviderConformanceDimensions {
    pub protocol_version: ConformanceEvidence,
    pub os_build: ConformanceEvidence,
    pub launch_identity: ConformanceEvidence,
    pub auth: ConformanceEvidence,
    pub model_options_commands: ConformanceEvidence,
    pub inputs_outputs: ConformanceEvidence,
    pub permission_allow_deny_defer: ConformanceEvidence,
    pub cancellation_quiescence: ConformanceEvidence,
    pub concurrency: ConformanceEvidence,
    pub continuation: ConformanceEvidence,
    pub restart_reconnect: ConformanceEvidence,
    pub private_state_boundary: ConformanceEvidence,
    pub conversation_dispatch: ConformanceEvidence,
}

/// One exact module route in the conformance matrix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProviderConformanceRow {
    pub module_id: &'static str,
    pub module_version: &'static str,
    pub registry_agent_id: &'static str,
    pub protocol: &'static str,
    pub factory: AdapterFactoryKind,
    pub production_dispatchable: bool,
    pub dimensions: ProviderConformanceDimensions,
}

/// Canonical V1 Conversation provider conformance matrix.
///
/// OpenCode HTTP/SSE is the only production-dispatchable row. ACP Claude/Codex
/// rows exist for exact identity tracking; their Conversation dispatch remains
/// UNPROVEN. Codex App Server (non-ACP) is a distinct protocol and is not an
/// ACP flavor—tracked separately when a module route exists.
pub(crate) fn provider_conformance_matrix() -> &'static [ProviderConformanceRow] {
    const OPENCODE: ProviderConformanceRow = ProviderConformanceRow {
        module_id: opencode::OPENCODE_MODULE_ID,
        module_version: opencode::OPENCODE_MODULE_VERSION,
        registry_agent_id: opencode::OPENCODE_REGISTRY_AGENT_ID,
        protocol: "OPENCODE_SERVER",
        factory: AdapterFactoryKind::OpenCodeHttpV2_0_32,
        production_dispatchable: true,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Code,
            inputs_outputs: ConformanceEvidence::Code,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Code,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Code,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Code,
        },
    };
    const CLAUDE_ACP: ProviderConformanceRow = ProviderConformanceRow {
        module_id: acp_providers::CLAUDE_AGENT_SDK_MODULE_ID,
        module_version: acp_providers::CLAUDE_AGENT_SDK_MODULE_VERSION,
        registry_agent_id: acp_providers::CLAUDE_AGENT_SDK_REGISTRY_AGENT_ID,
        protocol: "ACP",
        factory: AdapterFactoryKind::AcpClaudeAgentSdk,
        production_dispatchable: true,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Code,
            inputs_outputs: ConformanceEvidence::Code,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Code,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Code,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Code,
        },
    };
    const CODEX_ACP: ProviderConformanceRow = ProviderConformanceRow {
        module_id: acp_providers::CODEX_ACP_MODULE_ID,
        module_version: acp_providers::CODEX_ACP_MODULE_VERSION,
        registry_agent_id: acp_providers::CODEX_ACP_REGISTRY_AGENT_ID,
        protocol: "ACP",
        factory: AdapterFactoryKind::AcpCodexAppServer,
        production_dispatchable: true,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Code,
            inputs_outputs: ConformanceEvidence::Code,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Code,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Code,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Code,
        },
    };
    const CODEX_APP_SERVER: ProviderConformanceRow = ProviderConformanceRow {
        module_id: acp_providers::CODEX_APP_SERVER_MODULE_ID,
        module_version: acp_providers::CODEX_APP_SERVER_MODULE_VERSION,
        registry_agent_id: acp_providers::CODEX_APP_SERVER_REGISTRY_AGENT_ID,
        protocol: "CODEX_APP_SERVER",
        factory: AdapterFactoryKind::CodexAppServerNative,
        production_dispatchable: false,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Code,
            inputs_outputs: ConformanceEvidence::Code,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Unproven,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Unproven,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Unproven,
        },
    };
    const DEVIN_ACP: ProviderConformanceRow = ProviderConformanceRow {
        module_id: acp_providers::DEVIN_ACP_MODULE_ID,
        module_version: acp_providers::DEVIN_ACP_MODULE_VERSION,
        registry_agent_id: acp_providers::DEVIN_ACP_REGISTRY_AGENT_ID,
        protocol: "ACP",
        factory: AdapterFactoryKind::AcpDevin,
        production_dispatchable: false,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Code,
            inputs_outputs: ConformanceEvidence::Unproven,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Unproven,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Unproven,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Unproven,
        },
    };
    const ANTIGRAVITY_ACP: ProviderConformanceRow = ProviderConformanceRow {
        module_id: acp_providers::ANTIGRAVITY_ACP_MODULE_ID,
        module_version: acp_providers::ANTIGRAVITY_ACP_MODULE_VERSION,
        registry_agent_id: acp_providers::ANTIGRAVITY_ACP_REGISTRY_AGENT_ID,
        protocol: "ACP",
        factory: AdapterFactoryKind::AcpAntigravity,
        production_dispatchable: false,
        dimensions: ProviderConformanceDimensions {
            protocol_version: ConformanceEvidence::Code,
            os_build: ConformanceEvidence::Unproven,
            launch_identity: ConformanceEvidence::Code,
            auth: ConformanceEvidence::Unproven,
            model_options_commands: ConformanceEvidence::Unproven,
            inputs_outputs: ConformanceEvidence::Unproven,
            permission_allow_deny_defer: ConformanceEvidence::Code,
            cancellation_quiescence: ConformanceEvidence::Code,
            concurrency: ConformanceEvidence::Unproven,
            continuation: ConformanceEvidence::Unproven,
            restart_reconnect: ConformanceEvidence::Unproven,
            private_state_boundary: ConformanceEvidence::Code,
            conversation_dispatch: ConformanceEvidence::Unproven,
        },
    };
    &[
        OPENCODE,
        CLAUDE_ACP,
        CODEX_ACP,
        CODEX_APP_SERVER,
        DEVIN_ACP,
        ANTIGRAVITY_ACP,
    ]
}

/// Lookup by exact module id. Never brand-matches.
pub(crate) fn conformance_row_for_module(
    module_id: &str,
) -> Option<&'static ProviderConformanceRow> {
    provider_conformance_matrix()
        .iter()
        .find(|row| row.module_id == module_id)
}

/// True only when the matrix marks the module production-dispatchable and its
/// Conversation dispatch dimension is at least CODE.
pub(crate) fn matrix_allows_production_dispatch(module_id: &str) -> bool {
    conformance_row_for_module(module_id).is_some_and(|row| {
        row.production_dispatchable
            && matches!(
                row.dimensions.conversation_dispatch,
                ConformanceEvidence::Code
                    | ConformanceEvidence::Integrated
                    | ConformanceEvidence::Qualified
            )
            && row.factory.is_production_dispatchable()
    })
}

#[cfg(test)]
mod provider_conformance_tests {
    use super::*;
    use crate::agents::adapter_factory::AdapterFactoryKind;

    #[test]
    fn provider_conformance_opencode_claude_and_codex_are_production_dispatchable() {
        let rows = provider_conformance_matrix();
        assert_eq!(rows.len(), 6);
        let production: Vec<_> = rows
            .iter()
            .filter(|row| row.production_dispatchable)
            .collect();
        assert_eq!(production.len(), 3);
        assert!(matrix_allows_production_dispatch(opencode::OPENCODE_MODULE_ID));
        assert!(matrix_allows_production_dispatch(
            acp_providers::CLAUDE_AGENT_SDK_MODULE_ID
        ));
        assert!(matrix_allows_production_dispatch(
            acp_providers::CODEX_ACP_MODULE_ID
        ));
        assert!(!matrix_allows_production_dispatch(
            acp_providers::CODEX_APP_SERVER_MODULE_ID
        ));
        assert!(!matrix_allows_production_dispatch(
            acp_providers::DEVIN_ACP_MODULE_ID
        ));
        assert!(!matrix_allows_production_dispatch(
            acp_providers::ANTIGRAVITY_ACP_MODULE_ID
        ));
        assert!(!matrix_allows_production_dispatch("claude"));
        assert!(!matrix_allows_production_dispatch("codex-acp"));
    }

    #[test]
    fn provider_conformance_unpromoted_acp_rows_keep_dispatch_unproven() {
        for module_id in [
            acp_providers::DEVIN_ACP_MODULE_ID,
            acp_providers::ANTIGRAVITY_ACP_MODULE_ID,
        ] {
            let row = conformance_row_for_module(module_id).expect("row");
            assert_eq!(row.protocol, "ACP");
            assert!(!row.production_dispatchable);
            assert_eq!(
                row.dimensions.conversation_dispatch,
                ConformanceEvidence::Unproven
            );
            assert_eq!(row.dimensions.launch_identity, ConformanceEvidence::Code);
            assert_eq!(row.dimensions.protocol_version, ConformanceEvidence::Code);
        }
        for module_id in [
            acp_providers::CLAUDE_AGENT_SDK_MODULE_ID,
            acp_providers::CODEX_ACP_MODULE_ID,
        ] {
            let row = conformance_row_for_module(module_id).expect("row");
            assert_eq!(row.protocol, "ACP");
            assert!(row.production_dispatchable);
            assert_eq!(
                row.dimensions.conversation_dispatch,
                ConformanceEvidence::Code
            );
            assert_eq!(row.dimensions.launch_identity, ConformanceEvidence::Code);
            assert_eq!(row.dimensions.protocol_version, ConformanceEvidence::Code);
        }
    }

    #[test]
    fn provider_conformance_opencode_capability_dimensions_are_code() {
        let row = conformance_row_for_module(opencode::OPENCODE_MODULE_ID).expect("row");
        assert_eq!(row.dimensions.inputs_outputs, ConformanceEvidence::Code);
        assert_eq!(row.dimensions.concurrency, ConformanceEvidence::Code);
        assert_eq!(
            row.dimensions.permission_allow_deny_defer,
            ConformanceEvidence::Code
        );
        assert_eq!(
            row.dimensions.cancellation_quiescence,
            ConformanceEvidence::Code
        );
        assert_eq!(
            row.dimensions.conversation_dispatch,
            ConformanceEvidence::Code
        );
        // Packaged OS / live auth / UserRequest continuation remain separate.
        assert_eq!(row.dimensions.os_build, ConformanceEvidence::Unproven);
        assert_eq!(row.dimensions.auth, ConformanceEvidence::Unproven);
        assert_eq!(row.dimensions.continuation, ConformanceEvidence::Unproven);
    }

    #[test]
    fn provider_conformance_codex_app_server_is_not_an_acp_row() {
        // Codex App Server is a distinct protocol/module (`CODEX_APP_SERVER`),
        // never an ACP flavor.
        let codex_acp = conformance_row_for_module(acp_providers::CODEX_ACP_MODULE_ID).unwrap();
        assert_eq!(codex_acp.protocol, "ACP");
        assert_ne!(codex_acp.protocol, "CODEX_APP_SERVER");

        let app_server =
            conformance_row_for_module(acp_providers::CODEX_APP_SERVER_MODULE_ID).unwrap();
        assert_eq!(app_server.protocol, "CODEX_APP_SERVER");
        assert_eq!(app_server.factory, AdapterFactoryKind::CodexAppServerNative);
        assert!(!app_server.production_dispatchable);
    }
}
