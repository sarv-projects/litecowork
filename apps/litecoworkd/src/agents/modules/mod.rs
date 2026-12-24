//! Trusted AgentModule manifests and descriptor producers.
//!
//! A module is selected by exact identity (module id, pinned version, OS and
//! architecture), never by a brand match. Every module here is compiled into the
//! daemon; nothing is loaded from the Workspace or from a native agent.

pub(crate) mod acp_providers;
#[cfg(test)]
pub(crate) mod fixture_turn;
pub(crate) mod opencode;

use super::module_registry::AgentModuleRegistry;

/// The Runtime's trusted module registry. Registration failure is a programming
/// error caught by the module tests, so it fails closed to an empty registry.
///
/// ACP provider modules are registered for exact identity/factory mapping but
/// remain non-production for Conversation spawn until conformance admits them.
/// The fixture module is registered only under `cfg(test)`.
pub(crate) fn default_module_registry() -> AgentModuleRegistry {
    let mut registry = AgentModuleRegistry::default();
    if registry.register(opencode::manifest()).is_err() {
        return AgentModuleRegistry::default();
    }
    if registry
        .register(acp_providers::claude_agent_sdk_manifest())
        .is_err()
    {
        return AgentModuleRegistry::default();
    }
    if registry
        .register(acp_providers::codex_acp_manifest())
        .is_err()
    {
        return AgentModuleRegistry::default();
    }
    if registry
        .register(acp_providers::codex_app_server_manifest())
        .is_err()
    {
        return AgentModuleRegistry::default();
    }
    if registry
        .register(acp_providers::devin_acp_manifest())
        .is_err()
    {
        return AgentModuleRegistry::default();
    }
    if registry
        .register(acp_providers::antigravity_acp_manifest())
        .is_err()
    {
        return AgentModuleRegistry::default();
    }
    #[cfg(test)]
    {
        if registry.register(fixture_turn::manifest()).is_err() {
            return AgentModuleRegistry::default();
        }
    }
    registry
}
