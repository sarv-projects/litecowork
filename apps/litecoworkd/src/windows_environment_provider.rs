//! Windows Environment isolation provider foundation (B-35, docs/ENVIRONMENTS.md).
//!
//! Stages exact-pinned read-only inputs and an Attempt-private scratch directory
//! with protected owner/SYSTEM DACLs (`windows-local-security`) and produces an
//! honest, Runtime-local `IsolationAttestation`.
//!
//! Security boundary:
//! - Never coerces `NOT_ENFORCED` or `UNKNOWN` into `ENFORCED`.
//! - Every ENFORCED dimension is live-observed on this host by the cached
//!   probe (Job Object spawn+quiescence; AppContainer canary denial with
//!   positive control; AppContainer connect denial with parent control).
//!   Unobserved dimensions stay `NOT_ENFORCED` and the admission proof
//!   fails closed. Planning dispatch additionally stays blocked on Windows
//!   by the B-35 gate in `dispatch_blockers` until its owner decision lifts.

#![allow(dead_code)]

use crate::environment_isolation::{
    IsolationAttestation, IsolationIdentity, MAX_ATTESTATION_TTL_MS, PreparedRootDigests,
    ProviderIsolationFacts,
};
use domain_environment::environment::EnforcementStatus;
use local_environment_staging::{PinnedInput, PreparedEnvironment, StagingLimits, stage_inputs};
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
    /// True only after a live AppContainer child read the granted scratch
    /// (positive control) and was denied the outside canary on this host.
    pub filesystem_enforced: bool,
    pub reasons: Vec<String>,
}

/// Probe host Windows isolation capabilities by observation, never by cfg
/// flag: a dimension reports available only after a live contained child
/// proved it on this host (Job Object spawn+quiescence, AppContainer
/// filesystem canary deny with positive control, AppContainer network
/// connect denial with a parent positive control). Results are cached for
/// the daemon process lifetime; any probe failure stays fail-closed.
pub(crate) fn probe_windows_isolation_provider() -> WindowsIsolationProbe {
    static CACHE: std::sync::OnceLock<WindowsIsolationProbe> = std::sync::OnceLock::new();
    CACHE.get_or_init(run_windows_isolation_probe).clone()
}

fn run_windows_isolation_probe() -> WindowsIsolationProbe {
    #[cfg(target_os = "windows")]
    {
        observe_windows_isolation()
    }
    #[cfg(not(target_os = "windows"))]
    {
        WindowsIsolationProbe {
            operating_system: std::env::consts::OS.to_owned(),
            operating_system_build: std::env::consts::ARCH.to_owned(),
            job_object_available: false,
            dacl_restriction_available: false,
            appcontainer_network_enforced: false,
            filesystem_enforced: false,
            reasons: vec![
                "Windows Environment provider is unavailable on non-Windows hosts".to_owned(),
            ],
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_system_root() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

#[cfg(target_os = "windows")]
fn observe_job_object(cmd_path: &Path) -> bool {
    use windows_local_security::{JobResourceLimits, spawn_kill_on_drop_job_with_limits};
    let mut command = std::process::Command::new(cmd_path);
    command.args(["/c", "exit 0"]);
    let limits = JobResourceLimits {
        max_active_processes: Some(4),
        max_job_memory_bytes: Some(256 * 1024 * 1024),
        cpu_rate_percent: Some(50),
    };
    let spawned = spawn_kill_on_drop_job_with_limits(command, limits);
    let mut child = match spawned {
        Ok(child) => child,
        Err(_) => return false,
    };
    if child.resume().is_err() {
        let _ = child.kill_tree();
        return false;
    }
    match child.wait() {
        Ok(status) => status.success(),
        Err(_) => false,
    }
}

/// Returns (filesystem_enforced, network_enforced) by live observation.
#[cfg(target_os = "windows")]
fn observe_appcontainer_boundaries(
    scratch: &Path,
    canary: &Path,
    cmd_path: &Path,
    powershell_path: &Path,
) -> (bool, bool) {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_local_security::{
        AppContainerProfile, JobResourceLimits, spawn_zero_capability_appcontainer,
    };
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let profile_name = format!(
        "LiteCowork.B35.Probe.{}.{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let profile = match AppContainerProfile::create_or_open(
        &profile_name,
        "LiteCowork B35 Probe",
        "Zero-capability AppContainer boundary observation",
    ) {
        Ok(profile) => profile,
        Err(_) => return (false, false),
    };
    if profile.grant_directory_read_write(scratch).is_err() {
        let _ = profile.delete();
        return (false, false);
    }
    let limits = || JobResourceLimits {
        max_active_processes: Some(4),
        max_job_memory_bytes: Some(256 * 1024 * 1024),
        cpu_rate_percent: Some(50),
    };
    let run_in_container = |app: &Path, command_line: &str| -> Option<u32> {
        let mut child = spawn_zero_capability_appcontainer(
            &profile,
            app,
            command_line,
            Some(scratch),
            limits(),
        )
        .ok()?;
        child.resume().ok()?;
        child.wait(std::time::Duration::from_secs(20)).ok()
    };

    // Filesystem: positive control inside the granted scratch, then a canary
    // outside every grant must be denied.
    let _ = std::fs::write(scratch.join("inside.txt"), "inside-marker");
    let positive = run_in_container(
        cmd_path,
        "cmd.exe /c type inside.txt > inside-out.txt 2>nul",
    )
    .is_some_and(|code| code == 0)
        && std::fs::read_to_string(scratch.join("inside-out.txt"))
            .is_ok_and(|content| content.contains("inside-marker"));
    let canary_cmd = format!(
        "cmd.exe /c type \"{}\" > canary-out.txt 2>nul",
        canary.display()
    );
    let _ = run_in_container(cmd_path, &canary_cmd);
    let canary_denied = std::fs::read_to_string(scratch.join("canary-out.txt"))
        .map(|content| !content.contains("canary-secret"))
        .unwrap_or(true);
    let filesystem_enforced = positive && canary_denied;
    #[cfg(test)]
    eprintln!(
        "B35_FS positive={positive} canary_denied={canary_denied} inside_out={:?} canary_out={:?}",
        std::fs::read_to_string(scratch.join("inside-out.txt")),
        std::fs::read_to_string(scratch.join("canary-out.txt"))
    );

    // Network: parent proves its loopback listener is reachable, then the
    // zero-capability child must fail to connect. curl exit 7 = could not
    // connect (denied); exit 0 = connected (not denied). PowerShell is the
    // fallback client when curl is absent.
    let network_enforced = (|| -> Option<bool> {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        // Positive control: the parent itself can connect (kernel backlog).
        std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
        // Accept thread answers HTTP 200 so a permitted child exits 0 fast;
        // a denied child can never complete a connect and exits non-zero.
        let responder = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let curl_path = powershell_path
            .parent()
            .and_then(|dir| dir.parent().and_then(|dir| dir.parent()))
            .map(|root| root.join("curl.exe"))
            .filter(|path| path.is_file());
        let (app, command_line) = match &curl_path {
            Some(curl) => (
                curl.clone(),
                format!("curl.exe -m 3 -s -o NUL http://127.0.0.1:{port}/"),
            ),
            None => {
                std::fs::write(
                    scratch.join("net-probe.ps1"),
                    "try { $c = New-Object System.Net.Sockets.TcpClient; $c.Connect('127.0.0.1', [int]$args[0]); exit 11 } catch { exit 12 }\n",
                )
                .ok()?;
                (
                    powershell_path.to_path_buf(),
                    format!(
                        "powershell.exe -NoProfile -ExecutionPolicy Bypass -File net-probe.ps1 {port}"
                    ),
                )
            }
        };
        let code = run_in_container(&app, &command_line);
        #[cfg(test)]
        eprintln!("B35_NET client_exit={code:?} via_curl={}", curl_path.is_some());
        let denied = code.is_some_and(|code| code != 0);
        // Wake the accept thread so join cannot block if the child was denied.
        let _ = std::net::TcpStream::connect(("127.0.0.1", port));
        let _ = responder.join();
        Some(denied)
    })()
    .unwrap_or(false);

    let _ = profile.delete();
    (filesystem_enforced, network_enforced)
}

#[cfg(target_os = "windows")]
fn observe_windows_isolation() -> WindowsIsolationProbe {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(100);
    let seq = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let scratch =
        std::env::temp_dir().join(format!("litecowork-b35-probe-{}-{seq}", std::process::id()));
    let canary = std::env::temp_dir().join(format!(
        "litecowork-b35-canary-{}-{seq}.txt",
        std::process::id()
    ));
    let system_root = windows_system_root();
    let cmd_path = system_root.join("System32").join("cmd.exe");
    let powershell_path = system_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");

    let mut reasons = Vec::new();
    let setup_ok = std::fs::create_dir_all(&scratch).is_ok()
        && std::fs::write(&canary, "canary-secret").is_ok();
    let (job_object_available, dacl_restriction_available, filesystem_enforced, network_enforced) =
        if setup_ok {
            let job = observe_job_object(&cmd_path);
            let dacl = windows_local_security::secure_current_user_directory(&scratch).is_ok();
            let (fs, net) =
                observe_appcontainer_boundaries(&scratch, &canary, &cmd_path, &powershell_path);
            (job, dacl, fs, net)
        } else {
            (false, false, false, false)
        };
    if !job_object_available {
        reasons.push("Job Object containment was not observed live on this host.".to_owned());
    }
    if !filesystem_enforced {
        reasons.push(
            "AppContainer filesystem boundary was not observed live on this host.".to_owned(),
        );
    }
    if !network_enforced {
        reasons.push("AppContainer network denial was not observed live on this host.".to_owned());
    }
    if reasons.is_empty() {
        reasons.push("Job Object, AppContainer filesystem, and AppContainer network boundaries observed live on this host.".to_owned());
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let _ = std::fs::remove_file(&canary);
    WindowsIsolationProbe {
        operating_system: "windows".to_owned(),
        operating_system_build: std::env::consts::ARCH.to_owned(),
        job_object_available,
        dacl_restriction_available,
        appcontainer_network_enforced: network_enforced,
        filesystem_enforced,
        reasons,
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
        // Honest reporting: ENFORCED only where the live probe observed the
        // boundary on this host (Job Object spawn+quiescence, AppContainer
        // filesystem canary denial, AppContainer network denial).
        filesystem_enforcement: if probe.filesystem_enforced {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        },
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

    #[cfg(windows)]
    #[test]
    fn windows_probe_observes_boundaries_live_on_this_host() {
        let probe = probe_windows_isolation_provider();
        eprintln!(
            "B35_PROBE job={} dacl={} fs={} net={} reasons={:?}",
            probe.job_object_available,
            probe.dacl_restriction_available,
            probe.filesystem_enforced,
            probe.appcontainer_network_enforced,
            probe.reasons
        );
        assert!(
            probe.job_object_available,
            "Job Object spawn+quiescence must be observed live on Windows"
        );
        assert!(
            probe.dacl_restriction_available,
            "staging DACL restriction must be observed live on Windows"
        );
    }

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
        // Attestation must mirror the live probe observations exactly: an
        // ENFORCED dimension is claimed only where this host observed it.
        let probe = probe_windows_isolation_provider();
        let expected_fs = if probe.filesystem_enforced {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        };
        let expected_net = if probe.appcontainer_network_enforced {
            EnforcementStatus::Enforced
        } else {
            EnforcementStatus::NotEnforced
        };
        assert_eq!(staged.attestation.filesystem_enforcement, expected_fs);
        assert_eq!(staged.attestation.network_enforcement, expected_net);
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                staged.attestation.process_tree_enforcement,
                EnforcementStatus::Enforced,
                "Job Object containment must be observed live on Windows"
            );
            assert_eq!(
                staged.attestation.resource_limit_enforcement,
                EnforcementStatus::Enforced
            );
        }
        // The admission proof exists iff every dimension was observed ENFORCED.
        let all_enforced = [
            staged.attestation.filesystem_enforcement,
            staged.attestation.process_tree_enforcement,
            staged.attestation.network_enforcement,
            staged.attestation.resource_limit_enforcement,
        ]
        .iter()
        .all(|status| *status == EnforcementStatus::Enforced);
        assert_eq!(
            planning_isolation_admission_proof(
                &staged.attestation,
                staged.attestation.observed_at_ms
            )
            .is_some(),
            all_enforced,
            "proof iff all four dimensions observed ENFORCED"
        );
    }
}
