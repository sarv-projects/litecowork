//! ACP provider AgentModule manifests (002-T20 / 001-T33).
//!
//! Exact Claude Agent SDK and Codex App Server module identities are registered
//! for discovery and factory mapping. They are not production Conversation
//! dispatchable until a conformance row and spawn path are admitted; selection
//! that reaches STARTING must still pass `require_production_dispatchable`.

use crate::agents::control_descriptor::AgentControlDescriptor;
use crate::agents::module_registry::{
    AgentModuleLifecycleFeatures, AgentModuleManifest, OperatingArchitecture, OperatingSystem,
};

pub(crate) const CLAUDE_AGENT_SDK_MODULE_ID: &str = "claude_agent_sdk_acp";
pub(crate) const CLAUDE_AGENT_SDK_MODULE_VERSION: &str = "0.0.0-unqualified";
pub(crate) const CLAUDE_AGENT_SDK_REGISTRY_AGENT_ID: &str = "claude_agent_sdk_acp";

pub(crate) const CODEX_ACP_MODULE_ID: &str = "codex_acp";
pub(crate) const CODEX_ACP_MODULE_VERSION: &str = "0.0.0-unqualified";
pub(crate) const CODEX_ACP_REGISTRY_AGENT_ID: &str = "codex_acp";

pub(crate) fn claude_agent_sdk_manifest() -> AgentModuleManifest {
    AgentModuleManifest {
        module_id: CLAUDE_AGENT_SDK_MODULE_ID.to_owned(),
        module_version: CLAUDE_AGENT_SDK_MODULE_VERSION.to_owned(),
        descriptor_api_version: 1,
        registry_agent_ids: vec![CLAUDE_AGENT_SDK_REGISTRY_AGENT_ID.to_owned()],
        display_name: "Claude Agent SDK (ACP)".to_owned(),
        distribution_kinds: vec!["BINARY".to_owned()],
        supported_os: vec![
            OperatingSystem::Linux,
            OperatingSystem::Windows,
            OperatingSystem::Macos,
        ],
        supported_architectures: vec![
            OperatingArchitecture::X86_64,
            OperatingArchitecture::Aarch64,
        ],
        lifecycle_features: AgentModuleLifecycleFeatures {
            discover_installation: true,
            ..AgentModuleLifecycleFeatures::default()
        },
        descriptor_ttl_seconds: 900,
        probe_budget_per_minute: 3,
    }
}

pub(crate) fn codex_acp_manifest() -> AgentModuleManifest {
    AgentModuleManifest {
        module_id: CODEX_ACP_MODULE_ID.to_owned(),
        module_version: CODEX_ACP_MODULE_VERSION.to_owned(),
        descriptor_api_version: 1,
        registry_agent_ids: vec![CODEX_ACP_REGISTRY_AGENT_ID.to_owned()],
        display_name: "Codex App Server (ACP)".to_owned(),
        distribution_kinds: vec!["BINARY".to_owned()],
        supported_os: vec![
            OperatingSystem::Linux,
            OperatingSystem::Windows,
            OperatingSystem::Macos,
        ],
        supported_architectures: vec![
            OperatingArchitecture::X86_64,
            OperatingArchitecture::Aarch64,
        ],
        lifecycle_features: AgentModuleLifecycleFeatures {
            discover_installation: true,
            ..AgentModuleLifecycleFeatures::default()
        },
        descriptor_ttl_seconds: 900,
        probe_budget_per_minute: 3,
    }
}

fn sealed_acp_descriptor(
    registry_agent_id: &str,
    module_id: &str,
    module_version: &str,
    observed_at: &str,
    expires_at: &str,
) -> AgentControlDescriptor {
    let mut descriptor: AgentControlDescriptor = serde_json::from_value(serde_json::json!({
        "descriptor_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "descriptor_api_version": 1,
        "registry_agent_id": registry_agent_id,
        "module_id": module_id,
        "module_version": module_version,
        "harness_version": module_version,
        "protocol_version": "1",
        "installation": {
            "registry_agent_id": registry_agent_id,
            "module_id": module_id,
            "runtime_id": "runtime-1",
            "runtime_incarnation_id": "incarnation-1",
            "state": "INSTALLED",
            "installed_version": module_version,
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
            "protocol": "ACP",
            "protocol_version": "1",
            "session": {
                "resume": false,
                "steer": false,
                "interrupt": false,
                "cancel": true,
                "fork": false,
                "model_switch": "UNSUPPORTED"
            },
            "input": {"text": true, "image": false, "file": false, "resources": false},
            "extension": {"mcp_stdio": false, "mcp_http": false, "skills": false, "plugins": false, "dynamic_attach": false},
            "reporting": {"tool_calls": false, "plan": false, "usage": false, "native_subagents": false, "approvals": true},
            "environment": {"cwd": true, "extra_directories": false},
            "limits": {"max_context_hint": null, "max_concurrent_sessions": 1},
            "host_instruction_delivery": null
        },
        "observed_at": observed_at,
        "expires_at": expires_at
    }))
    .expect("acp descriptor schema");
    descriptor.descriptor_digest = descriptor.computed_digest().expect("digest");
    descriptor.validate().expect("validates");
    descriptor
}

#[cfg(test)]
pub(crate) fn sealed_claude_descriptor(observed_at: &str, expires_at: &str) -> AgentControlDescriptor {
    sealed_acp_descriptor(
        CLAUDE_AGENT_SDK_REGISTRY_AGENT_ID,
        CLAUDE_AGENT_SDK_MODULE_ID,
        CLAUDE_AGENT_SDK_MODULE_VERSION,
        observed_at,
        expires_at,
    )
}

#[cfg(test)]
pub(crate) fn sealed_codex_descriptor(observed_at: &str, expires_at: &str) -> AgentControlDescriptor {
    sealed_acp_descriptor(
        CODEX_ACP_REGISTRY_AGENT_ID,
        CODEX_ACP_MODULE_ID,
        CODEX_ACP_MODULE_VERSION,
        observed_at,
        expires_at,
    )
}
