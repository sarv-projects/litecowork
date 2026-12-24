//! Explicit, short-lived Devin CLI (`devin acp`) profile probe.
//!
//! Wire authority: https://docs.devin.ai/cli/reference/commands and
//! https://docs.devin.ai/cli/acp/xcode .
//!
//! Probe output is a sanitized in-memory projection only: native account
//! payloads, API keys (`WINDSURF_API_KEY`), and local credentials are never
//! logged or persisted here.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use serde::Serialize;
use serde_json::Value;

const MAX_DEVIN_MODEL_OPTIONS: usize = 128;
const MAX_DEVIN_OPTION_TEXT: usize = 128;
const MAX_PROBE_OUTPUT_BYTES: usize = 32 * 1024;
const PROBE_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DevinProbeReadiness {
    Complete,
    Partial,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DevinAuthObservation {
    /// `devin auth status` or `WINDSURF_API_KEY` indicates credentials exist.
    Configured,
    /// `devin auth status` explicitly indicates login is required.
    NeedsAuth,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum DevinAuthMethodKind {
    /// Native browser flow (`devin auth login` / ACP `devin-browser`).
    DevinBrowser,
    /// Headless manual token flow (`devin auth login --force-manual-token-flow`).
    ForceManualToken,
    /// Environment variable (`WINDSURF_API_KEY`) or ACP `_meta.api_key`.
    ApiKeyEnv,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DevinModelOption {
    pub id: String,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DevinProfileProbe {
    pub agent_id: &'static str,
    pub protocol: &'static str,
    pub cli_version: Option<String>,
    pub probe_readiness: DevinProbeReadiness,
    pub authentication: DevinAuthObservation,
    pub supported_auth_methods: Vec<DevinAuthMethodKind>,
    pub model_options: Vec<DevinModelOption>,
    pub model_options_truncated: bool,
    pub supports_runtime_config_options: bool,
    pub inference_access_verified: bool,
}

impl DevinProfileProbe {
    pub(crate) fn initial() -> Self {
        Self {
            agent_id: "devin",
            protocol: "ACP",
            cli_version: None,
            probe_readiness: DevinProbeReadiness::Failed,
            authentication: DevinAuthObservation::Unknown,
            supported_auth_methods: vec![
                DevinAuthMethodKind::DevinBrowser,
                DevinAuthMethodKind::ForceManualToken,
                DevinAuthMethodKind::ApiKeyEnv,
            ],
            model_options: Vec::new(),
            model_options_truncated: false,
            supports_runtime_config_options: true,
            inference_access_verified: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct DevinOfferAssessment {
    pub compatible: bool,
    pub readiness: &'static str,
    pub reason: Option<&'static str>,
}

/// Evaluate whether a Devin CLI probe admits a bindable Runtime offer.
pub(crate) fn devin_runtime_offer_assessment(probe: &DevinProfileProbe) -> DevinOfferAssessment {
    if probe.cli_version.is_none() {
        return DevinOfferAssessment {
            compatible: false,
            readiness: "UNAVAILABLE",
            reason: Some("Devin CLI version was not observed"),
        };
    }
    match probe.probe_readiness {
        DevinProbeReadiness::Complete => match probe.authentication {
            DevinAuthObservation::Configured => DevinOfferAssessment {
                compatible: true,
                readiness: "STARTABLE",
                reason: None,
            },
            DevinAuthObservation::NeedsAuth => DevinOfferAssessment {
                compatible: true,
                readiness: "NEEDS_AUTH",
                reason: Some("Devin CLI requires authentication (`devin auth login`)"),
            },
            DevinAuthObservation::Unknown => DevinOfferAssessment {
                compatible: true,
                readiness: "DEGRADED",
                reason: Some("Devin CLI authentication state could not be verified"),
            },
        },
        DevinProbeReadiness::Partial => DevinOfferAssessment {
            compatible: false,
            readiness: "DEGRADED",
            reason: Some("Devin CLI profile probe was partial"),
        },
        DevinProbeReadiness::Failed => DevinOfferAssessment {
            compatible: false,
            readiness: "UNAVAILABLE",
            reason: Some("Devin CLI profile probe failed"),
        },
    }
}

/// Resolve an installed `devin` executable without invoking a shell.
pub(crate) fn resolve_devin_executable() -> Option<PathBuf> {
    let candidates = if cfg!(windows) {
        ["devin.exe", "devin.cmd", "devin"]
    } else {
        ["devin", "devin", "devin"]
    };
    #[cfg(windows)]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let devin_bin = PathBuf::from(local_app_data)
                .join("Programs")
                .join("Devin")
                .join("bin");
            for name in candidates {
                let candidate = devin_bin.join(name);
                if candidate.is_file() {
                    return std::fs::canonicalize(&candidate).ok().or(Some(candidate));
                }
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in candidates {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return std::fs::canonicalize(&candidate).ok().or(Some(candidate));
            }
        }
    }
    None
}

/// Parse sanitized version text from `devin --version` output.
pub(crate) fn parse_devin_version_output(stdout: &str) -> Option<String> {
    let line = stdout.lines().find(|l| !l.trim().is_empty())?.trim();
    let token = line
        .split_whitespace()
        .rev()
        .find(|part| part.chars().any(|c| c.is_ascii_digit()))?
        .trim_start_matches('v');
    if token.is_empty() || token.len() > 64 || token.chars().any(char::is_control) {
        return None;
    }
    Some(token.to_owned())
}

/// Classify `devin auth status` output without retaining any secret or token.
pub(crate) fn parse_devin_auth_status(
    exit_success: bool,
    stdout: &str,
    stderr: &str,
    has_windsurf_api_key_env: bool,
) -> DevinAuthObservation {
    if has_windsurf_api_key_env {
        return DevinAuthObservation::Configured;
    }
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if combined.contains("not logged in")
        || combined.contains("unauthenticated")
        || combined.contains("no credentials")
        || combined.contains("login required")
        || combined.contains("run `devin auth login`")
    {
        return DevinAuthObservation::NeedsAuth;
    }
    if exit_success
        && (combined.contains("logged in")
            || combined.contains("authenticated")
            || combined.contains("active session")
            || combined.contains("valid"))
    {
        return DevinAuthObservation::Configured;
    }
    DevinAuthObservation::Unknown
}

/// Extract bounded runtime model options from an ACP `session/new` `configOptions`
/// payload (Devin CLI exposes 100+ models via `configOption` at `session/new`).
pub(crate) fn extract_devin_model_options_from_config_options(
    config_options: &Value,
) -> (Vec<DevinModelOption>, bool) {
    let mut models = Vec::new();
    let mut truncated = false;
    let Some(items) = config_options.as_array() else {
        return (models, truncated);
    };
    for option in items {
        let is_model_option = option
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case("model"))
            || option
                .get("category")
                .and_then(Value::as_str)
                .is_some_and(|cat| cat.eq_ignore_ascii_case("model"));
        if !is_model_option {
            continue;
        }
        let Some(choices) = option.get("options").and_then(Value::as_array) else {
            continue;
        };
        for choice in choices {
            let Some(raw_id) = choice
                .get("value")
                .or_else(|| choice.get("id"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let id = raw_id.trim();
            if id.is_empty() || id.len() > MAX_DEVIN_OPTION_TEXT || id.chars().any(char::is_control)
            {
                continue;
            }
            if models.len() >= MAX_DEVIN_MODEL_OPTIONS {
                truncated = true;
                break;
            }
            let display_name = choice
                .get("name")
                .or_else(|| choice.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= MAX_DEVIN_OPTION_TEXT
                        && !s.chars().any(char::is_control)
                })
                .map(str::to_owned);
            models.push(DevinModelOption {
                id: id.to_owned(),
                display_name,
            });
        }
    }
    (models, truncated)
}

fn run_bounded_cli_command(executable: &Path, args: &[&str]) -> Option<(bool, String, String)> {
    let mut child = Command::new(executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child.wait_with_output().ok()?;
                let stdout = String::from_utf8_lossy(
                    &output.stdout[..output.stdout.len().min(MAX_PROBE_OUTPUT_BYTES)],
                )
                .into_owned();
                let stderr = String::from_utf8_lossy(
                    &output.stderr[..output.stderr.len().min(MAX_PROBE_OUTPUT_BYTES)],
                )
                .into_owned();
                return Some((status.success(), stdout, stderr));
            }
            Ok(None) => {
                if start.elapsed() >= PROBE_COMMAND_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return None,
        }
    }
}

/// Run a bounded, read-only Devin CLI profile probe (`--version` + `auth status`).
pub(crate) fn probe_devin_profile(executable: &Path) -> DevinProfileProbe {
    let mut probe = DevinProfileProbe::initial();
    if !executable.is_file() {
        return probe;
    }

    if let Some((ok, stdout, _stderr)) = run_bounded_cli_command(executable, &["--version"])
        && ok
    {
        probe.cli_version = parse_devin_version_output(&stdout);
    }
    if probe.cli_version.is_none() {
        return probe;
    }

    let has_env_key = std::env::var_os("WINDSURF_API_KEY")
        .is_some_and(|v| !v.is_empty());
    if let Some((ok, stdout, stderr)) = run_bounded_cli_command(executable, &["auth", "status"]) {
        probe.authentication = parse_devin_auth_status(ok, &stdout, &stderr, has_env_key);
        probe.probe_readiness = DevinProbeReadiness::Complete;
    } else if has_env_key {
        probe.authentication = DevinAuthObservation::Configured;
        probe.probe_readiness = DevinProbeReadiness::Complete;
    } else {
        probe.probe_readiness = DevinProbeReadiness::Partial;
    }

    probe
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_devin_version_and_rejects_malformed() {
        assert_eq!(
            parse_devin_version_output("devin 0.14.2\n"),
            Some("0.14.2".to_owned())
        );
        assert_eq!(
            parse_devin_version_output("v1.2.0-beta.1"),
            Some("1.2.0-beta.1".to_owned())
        );
        assert_eq!(parse_devin_version_output("   \n"), None);
    }

    #[test]
    fn classifies_devin_auth_status_safely() {
        assert_eq!(
            parse_devin_auth_status(true, "Logged in as dev@example.com", "", false),
            DevinAuthObservation::Configured
        );
        assert_eq!(
            parse_devin_auth_status(false, "", "Not logged in. Run `devin auth login`.", false),
            DevinAuthObservation::NeedsAuth
        );
        assert_eq!(
            parse_devin_auth_status(false, "", "Not logged in", true),
            DevinAuthObservation::Configured
        );
        assert_eq!(
            parse_devin_auth_status(false, "", "network timeout", false),
            DevinAuthObservation::Unknown
        );
    }

    #[test]
    fn extracts_devin_config_option_models_with_bounds() {
        let payload = json!([
            {
                "id": "model",
                "category": "model",
                "options": [
                    { "value": "swe-1.5", "name": "SWE-1.5" },
                    { "value": "claude-sonnet-4.5", "name": "Claude Sonnet 4.5" }
                ]
            },
            {
                "id": "mode",
                "category": "mode",
                "options": [
                    { "value": "plan", "name": "Plan" }
                ]
            }
        ]);
        let (models, truncated) = extract_devin_model_options_from_config_options(&payload);
        assert!(!truncated);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "swe-1.5");
        assert_eq!(models[0].display_name.as_deref(), Some("SWE-1.5"));
        assert_eq!(models[1].id, "claude-sonnet-4.5");
    }

    #[test]
    fn devin_offer_assessment_reflects_version_and_auth() {
        let mut probe = DevinProfileProbe::initial();
        assert!(!devin_runtime_offer_assessment(&probe).compatible);

        probe.cli_version = Some("0.14.2".to_owned());
        probe.probe_readiness = DevinProbeReadiness::Complete;
        probe.authentication = DevinAuthObservation::NeedsAuth;
        let needs_auth = devin_runtime_offer_assessment(&probe);
        assert!(needs_auth.compatible);
        assert_eq!(needs_auth.readiness, "NEEDS_AUTH");

        probe.authentication = DevinAuthObservation::Configured;
        let startable = devin_runtime_offer_assessment(&probe);
        assert!(startable.compatible);
        assert_eq!(startable.readiness, "STARTABLE");
    }
}
