//! Fixture AgentModule for 001-T33 registry-selected dispatch proofs.
//!
//! Selected only by exact registry identity. Never claims a live provider and
//! never launches ACP or OpenCode.

use crate::agents::control_descriptor::AgentControlDescriptor;
use crate::agents::module_registry::{
    AgentModuleLifecycleFeatures, AgentModuleManifest, OperatingArchitecture, OperatingSystem,
};

pub(crate) const FIXTURE_MODULE_ID: &str = "fixture_turn";
pub(crate) const FIXTURE_MODULE_VERSION: &str = "0.0.1";
pub(crate) const FIXTURE_REGISTRY_AGENT_ID: &str = "fixture_turn";

pub(crate) fn manifest() -> AgentModuleManifest {
    AgentModuleManifest {
        module_id: FIXTURE_MODULE_ID.to_owned(),
        module_version: FIXTURE_MODULE_VERSION.to_owned(),
        descriptor_api_version: 1,
        registry_agent_ids: vec![FIXTURE_REGISTRY_AGENT_ID.to_owned()],
        display_name: "Fixture Turn".to_owned(),
        distribution_kinds: vec!["OTHER".to_owned()],
        supported_os: vec![
            OperatingSystem::Linux,
            OperatingSystem::Windows,
            OperatingSystem::Macos,
        ],
        supported_architectures: vec![
            OperatingArchitecture::X86_64,
            OperatingArchitecture::Aarch64,
        ],
        lifecycle_features: AgentModuleLifecycleFeatures::default(),
        descriptor_ttl_seconds: 900,
        probe_budget_per_minute: 3,
    }
}

/// Build a sealed, validated descriptor for fixture-module selection tests.
pub(crate) fn sealed_descriptor(
    observed_at: &str,
    expires_at: &str,
) -> AgentControlDescriptor {
    let mut descriptor: AgentControlDescriptor = serde_json::from_value(serde_json::json!({
        "descriptor_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "descriptor_api_version": 1,
        "registry_agent_id": FIXTURE_REGISTRY_AGENT_ID,
        "module_id": FIXTURE_MODULE_ID,
        "module_version": FIXTURE_MODULE_VERSION,
        "harness_version": null,
        "protocol_version": "fixture",
        "installation": {
            "registry_agent_id": FIXTURE_REGISTRY_AGENT_ID,
            "module_id": FIXTURE_MODULE_ID,
            "runtime_id": "runtime-fixture",
            "runtime_incarnation_id": "incarnation-fixture",
            "state": "INSTALLED",
            "installed_version": FIXTURE_MODULE_VERSION,
            "available_version": null,
            "installation_source": "fixture",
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
            "protocol": "FIXTURE",
            "protocol_version": "fixture",
            "session": {
                "resume": false,
                "steer": false,
                "interrupt": true,
                "cancel": true,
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
    .expect("fixture descriptor schema");
    descriptor.descriptor_digest = descriptor
        .computed_digest()
        .expect("fixture digest computes");
    descriptor
        .validate()
        .expect("fixture descriptor validates");
    descriptor
}
