use super::{
    AgentInstallation, AuthenticationReadiness, SessionReadiness, discover_version_with_prefixes,
};

pub(super) fn discover() -> AgentInstallation {
    // OpenCode v2 prints `opencode v2.0.32`, while older/other builds may print
    // a bare semver. Cold Windows invocations can exceed 2s, so keep a 10s bound.
    let (installation, version) = discover_version_with_prefixes(
        "opencode",
        &["--version"],
        &["opencode v", "opencode ", ""],
        false,
        std::time::Duration::from_secs(10),
        &["node"],
    );
    AgentInstallation {
        agent_id: "opencode",
        display_name: "OpenCode",
        protocol_candidate: "ACP",
        installation,
        version,
        authentication: AuthenticationReadiness::Unknown,
        session_readiness: SessionReadiness::NotProbed,
    }
}

pub(super) fn unavailable() -> AgentInstallation {
    AgentInstallation {
        agent_id: "opencode",
        display_name: "OpenCode",
        protocol_candidate: "ACP",
        installation: super::InstallationState::VersionUnavailable,
        version: None,
        authentication: AuthenticationReadiness::Unknown,
        session_readiness: SessionReadiness::NotProbed,
    }
}
