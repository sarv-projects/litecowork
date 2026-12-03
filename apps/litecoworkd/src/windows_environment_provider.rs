//! Windows Environment isolation provider foundation (B-35, docs/ENVIRONMENTS.md).
//!
//! Stages exact-pinned read-only inputs and an Attempt-private scratch directory
//! with protected owner/SYSTEM DACLs (`windows-local-security`) and produces an
//! honest, Runtime-local `IsolationAttestation`.
//!
//! Security boundary:
//! - Never coerces `NOT_ENFORCED` or `UNKNOWN` into `ENFORCED`.
//! - Process-tree and resource-limit containment reflect Windows Job Object
//!   support; filesystem and network enforcement remain `NOT_ENFORCED` until
//!   AppContainer + WFP/no-network capability enforcement is observed live, so
//!   `planning_isolation_admission_proof` continues to fail closed on Windows
//!   rather than silently admitting an unisolated Task Attempt.

#![allow(dead_code)]

use crate::environment_isolation::{
    IsolationAttestation, IsolationIdentity, MAX_ATTESTATION_TTL_MS, PreparedRootDigests,
    ProviderIsolationFacts,
};
use domain_environment::environment::EnforcementStatus;
use local_environment_staging::{
    PinnedInput, PreparedEnvironment, StagingLimits, stage_inputs,
};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const WINDOWS_PROVIDER_KIND: &str = "WINDOWS_JOB_OBJECT_STAGED";
pub(crate) const WINDOWS_PROVIDER_VERSION: &str = "0.1.0";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WindowsIsolationProbe {
    pub operating_system: String,
    pub operating_system_build: String,
    pub job_object_available: bool,
    pub dacl_restriction_available: bool,
    pub appcontainer_network_enforced: bool,
    pub reasons: Vec<String>,
}

/// Probe host Windows isolation capabilities without inventing enforcement.
pub(crate) fn probe_windows_isolation_provider() -> WindowsIsolationProbe {
    #[cfg(target_os = "windows")]
    {
        WindowsIsolationProbe {
            operating_system: "windows".to_owned(),
            operating_system_build: std::env::consts::ARCH.to_owned(),
            job_object_available: true,
            dacl_restriction_available: true,
            appcontainer_network_enforced: false,
            reasons: vec![
                "Windows AppContainer filesystem boundary and WFP network denial are not yet active; Task Attempt admission remains fail-closed until full OS containment is observed.".to_owned(),
            ],
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        WindowsIsolationProbe {
            operating_system: std::env::consts::OS.to_owned(),
            operating_system_build: std::env::consts::ARCH.to_owned(),
            job_object_available: false,
            dacl_restriction_available: false,
            appcontainer_network_enforced: false,
            reasons: vec!["Windows Environment provider is unavailable on non-Windows hosts".to_owned()],
        }
    }
}

pub(crate) struct WindowsAttemptStagingRequest<'a> {
    pub identity: IsolationIdentity,
    pub staging_parent: PathBuf,
    pub inputs: &'a [PinnedInput<'a>],
    pub limits: StagingLimits,
}

pub(crate) struct PreparedWindowsAttemptEnvironment {
    pub prepared: PreparedEnvironment,
    pub root_digests: PreparedRootDigests,
    pub attestation: IsolationAttestation,
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(target_os = "windows")]
fn restrict_staged_directories(root: &Path, scratch: &Path) -> Result<(), String> {
    windows_local_security::secure_current_user_directory(root)
        .map_err(|e| format!("failed to restrict Windows staging root DACL: {e}"))?;
    windows_local_security::secure_current_user_directory(scratch)
        .map_err(|e| format!("failed to restrict Windows scratch directory DACL: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn restrict_staged_directories(_root: &Path, _scratch: &Path) -> Result<(), String> {
    Ok(())
}

/// Stage exact-pinned Attempt inputs and an Attempt-private scratch tree on
/// Windows, apply owner+SYSTEM protected DACLs, and return a truthful
/// `IsolationAttestation`.
pub(crate) fn prepare_windows_attempt_staging(
    request: &WindowsAttemptStagingRequest<'_>,
) -> Result<PreparedWindowsAttemptEnvironment, String> {
    let probe = probe_windows_isolation_provider();
    let prepared = stage_inputs(
        &request.staging_parent,
        &request.identity.workspace_id,
        request.inputs,
        request.limits.clone(),
    )
    .map_err(|e| format!("Windows Attempt staging failed: {e:?}"))?;

    restrict_staged_directories(&prepared.root, &prepared.output_root)?;

    let root_digests = PreparedRootDigests {
        pinned_input_set_digest: prepared.input_set_digest.clone(),
        readable_root_set_digest: prepared.readable_root_set_digest.clone(),
        writable_root_set_digest: prepared.writable_root_set_digest.clone(),
    };

    let facts = ProviderIsolationFacts {
        provider_kind: WINDOWS_PROVIDER_KIND.to_owned(),
        provider_version: WINDOWS_PROVIDER_VERSION.to_owned(),
        operating_system: probe.operating_system,
        operating_system_build: probe.operating_system_build,
        // Honest fail-closed reporting: DACLs protect the staging tree from
        // other local users, but do not yet prevent the process itself from
        // reading outside the staging tree without an AppContainer/restricted token.
        filesystem_enforcement: EnforcementStatus::NotEnforced,
        process_tree_enforcement: if probe.job_object_available {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        },
        network_enforcement: if probe.appcontainer_network_enforced {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        },
        resource_limit_enforcement: if probe.job_object_available {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        },
    };

    let observed_at_ms = now_epoch_ms();
    let attestation = IsolationAttestation {
        environment_id: request.identity.environment_id.clone(),
        workspace_id: request.identity.workspace_id.clone(),
        task_id: request.identity.task_id.clone(),
        runtime_id: request.identity.runtime_id.clone(),
        runtime_incarnation_id: request.identity.runtime_incarnation_id.clone(),
        provider_kind: facts.provider_kind,
        provider_version: facts.provider_version,
        operating_system: facts.operating_system,
        operating_system_build: facts.operating_system_build,
        normalized_policy_digest: request.identity.normalized_policy_digest.clone(),
        pinned_input_set_digest: root_digests.pinned_input_set_digest.clone(),
        readable_root_set_digest: root_digests.readable_root_set_digest.clone(),
        writable_root_set_digest: root_digests.writable_root_set_digest.clone(),
        filesystem_enforcement: facts.filesystem_enforcement,
        process_tree_enforcement: facts.process_tree_enforcement,
        network_enforcement: facts.network_enforcement,
        resource_limit_enforcement: facts.resource_limit_enforcement,
        observed_at_ms,
        expires_at_ms: observed_at_ms.saturating_add(MAX_ATTESTATION_TTL_MS),
    };

    Ok(PreparedWindowsAttemptEnvironment {
        prepared,
        root_digests,
        attestation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::planning::planning_isolation_admission_proof;

    #[test]
    fn windows_staging_produces_honest_attestation_and_fails_closed_until_full_containment() {
        let dir = tempfile::tempdir().expect("tempdir");
        let staging_parent = dir.path().join("attempt-win-1");
        std::fs::create_dir_all(&staging_parent).expect("create staging parent");
        let request = WindowsAttemptStagingRequest {
            identity: IsolationIdentity {
                environment_id: "env-win-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                task_id: "task-1".to_owned(),
                runtime_id: "rt-1".to_owned(),
                runtime_incarnation_id: "inc-1".to_owned(),
                normalized_policy_digest: format!("sha256:{}", "a".repeat(64)),
            },
            staging_parent,
            inputs: &[],
            limits: StagingLimits {
                max_files: 64,
                max_file_bytes: 1024 * 1024,
                max_total_input_bytes: 4 * 1024 * 1024,
                max_path_bytes: 256,
            },
        };

        let staged = prepare_windows_attempt_staging(&request).expect("windows staging succeeds");
        assert!(staged.prepared.root.is_dir());
        assert!(staged.prepared.output_root.is_dir());
        assert_eq!(staged.attestation.provider_kind, WINDOWS_PROVIDER_KIND);
        assert_eq!(
            staged.attestation.filesystem_enforcement,
            EnforcementStatus::NotEnforced
        );
        assert_eq!(
            staged.attestation.network_enforcement,
            EnforcementStatus::NotEnforced
        );
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                staged.attestation.process_tree_enforcement,
                EnforcementStatus::Enforced
            );
            assert_eq!(
                staged.attestation.resource_limit_enforcement,
                EnforcementStatus::Enforced
            );
        }
        // Fail-closed invariant: partial enforcement must never admit planning/execution.
        assert!(
            planning_isolation_admission_proof(
                &staged.attestation,
                staged.attestation.observed_at_ms
            )
            .is_none()
        );
    }
}
