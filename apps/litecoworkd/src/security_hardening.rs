//! Phase C3 Security & Lifecycle Hardening:
//! 1. PID-lineage anti-self-approval guard: prevents any process descending from a managed
//!    agent/subagent from approving its own or another agent's `Standard`/`HardBoundary` action.
//! 2. Below-browser egress proxy policy: default-deny host/port allowlist with strict SSRF
//!    blocking for loopback, RFC1918 private ranges, link-local/cloud metadata, and non-HTTP(S).
//! 3. Pure-Rust transactional self-updater: staging + SHA-256 verification + atomic swap plan
//!    with downgrade guard and deterministic rollback.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

const MAX_PID_LINEAGE_DEPTH: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ApprovalOriginDecision {
    AllowedHumanOrigin { caller_pid: u32 },
    DeniedSelfApproval { caller_pid: u32, ancestor_agent_pid: u32 },
    DeniedUnverifiedLineage { caller_pid: u32, reason: &'static str },
}

/// Process-tree lineage verifier that walks `pid -> ppid` chains against active agent PIDs.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProcessLineageGuard {
    parent_by_pid: HashMap<u32, u32>,
    active_agent_pids: HashSet<u32>,
}

impl ProcessLineageGuard {
    pub(crate) fn new(
        parent_by_pid: HashMap<u32, u32>,
        active_agent_pids: HashSet<u32>,
    ) -> Self {
        Self {
            parent_by_pid,
            active_agent_pids,
        }
    }

    pub(crate) fn verify_approval_caller(&self, caller_pid: u32) -> ApprovalOriginDecision {
        if caller_pid == 0 {
            return ApprovalOriginDecision::DeniedUnverifiedLineage {
                caller_pid,
                reason: "zero_pid",
            };
        }
        let mut visited = HashSet::new();
        let mut current = caller_pid;
        for _ in 0..MAX_PID_LINEAGE_DEPTH {
            if self.active_agent_pids.contains(&current) {
                return ApprovalOriginDecision::DeniedSelfApproval {
                    caller_pid,
                    ancestor_agent_pid: current,
                };
            }
            if !visited.insert(current) {
                return ApprovalOriginDecision::DeniedUnverifiedLineage {
                    caller_pid,
                    reason: "pid_cycle_detected",
                };
            }
            match self.parent_by_pid.get(&current).copied() {
                Some(parent) if parent != 0 && parent != current => current = parent,
                _ => return ApprovalOriginDecision::AllowedHumanOrigin { caller_pid },
            }
        }
        ApprovalOriginDecision::DeniedUnverifiedLineage {
            caller_pid,
            reason: "lineage_depth_exceeded",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum EgressDecision {
    Allow,
    Deny { reason: &'static str },
}

/// Below-browser egress proxy policy enforcing scheme, SSRF IP blocklist, and host allowlist.
#[derive(Clone, Debug, Default)]
pub(crate) struct EgressProxyPolicy {
    allowed_hosts: HashSet<String>,
    allowed_ports: HashSet<u16>,
}

impl EgressProxyPolicy {
    pub(crate) fn new(allowed_hosts: impl IntoIterator<Item = String>) -> Self {
        let mut allowed_ports = HashSet::new();
        allowed_ports.insert(443);
        Self {
            allowed_hosts: allowed_hosts
                .into_iter()
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            allowed_ports,
        }
    }

    pub(crate) fn evaluate(&self, scheme: &str, host: &str, port: u16) -> EgressDecision {
        let scheme_lc = scheme.trim().to_ascii_lowercase();
        if scheme_lc != "https" && scheme_lc != "http" {
            return EgressDecision::Deny {
                reason: "disallowed_scheme",
            };
        }
        if !self.allowed_ports.contains(&port) {
            return EgressDecision::Deny {
                reason: "disallowed_port",
            };
        }
        let host_lc = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
        if host_lc.is_empty()
            || host_lc == "localhost"
            || host_lc.ends_with(".localhost")
            || host_lc.ends_with(".local")
            || host_lc.ends_with(".internal")
        {
            return EgressDecision::Deny {
                reason: "blocked_local_hostname",
            };
        }
        if let Ok(ip) = host_lc.parse::<IpAddr>() {
            if is_private_or_special_ip(ip) {
                return EgressDecision::Deny {
                    reason: "blocked_private_or_metadata_ip",
                };
            }
        }
        if self.allowed_hosts.contains(&host_lc) {
            EgressDecision::Allow
        } else {
            EgressDecision::Deny {
                reason: "host_not_allowlisted",
            }
        }
    }
}

fn is_private_or_special_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct UpdateManifest {
    pub version: (u32, u32, u32),
    pub expected_sha256_hex: String,
    pub binary_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SelfUpdateError {
    DowngradeRejected {
        current: (u32, u32, u32),
        target: (u32, u32, u32),
    },
    InvalidBinaryName,
    HashMismatch {
        expected: String,
        actual: String,
    },
    IoError(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UpdateTransactionReceipt {
    pub active_path: PathBuf,
    pub backup_path: PathBuf,
    pub verified_sha256_hex: String,
}

/// Pure-Rust transactional self-updater: verifies semver monotonicity + SHA-256 digest of
/// staged bytes, swaps `active -> active.bak` and `staged -> active`, and supports rollback.
pub(crate) fn apply_transactional_binary_update(
    install_dir: &Path,
    current_version: (u32, u32, u32),
    manifest: &UpdateManifest,
    staged_bytes: &[u8],
) -> Result<UpdateTransactionReceipt, SelfUpdateError> {
    if manifest.version <= current_version {
        return Err(SelfUpdateError::DowngradeRejected {
            current: current_version,
            target: manifest.version,
        });
    }
    let name_path = Path::new(&manifest.binary_name);
    let valid_single_name = !manifest.binary_name.is_empty()
        && name_path.components().count() == 1
        && matches!(name_path.components().next(), Some(Component::Normal(_)));
    if !valid_single_name {
        return Err(SelfUpdateError::InvalidBinaryName);
    }

    let actual_hex = hex::encode(Sha256::digest(staged_bytes));
    let expected_lc = manifest.expected_sha256_hex.trim().to_ascii_lowercase();
    if actual_hex != expected_lc {
        return Err(SelfUpdateError::HashMismatch {
            expected: expected_lc,
            actual: actual_hex,
        });
    }

    let active_path = install_dir.join(&manifest.binary_name);
    let staged_path = install_dir.join(format!("{}.staged", manifest.binary_name));
    let backup_path = install_dir.join(format!("{}.bak", manifest.binary_name));

    std::fs::write(&staged_path, staged_bytes)
        .map_err(|e| SelfUpdateError::IoError(e.to_string()))?;

    if backup_path.exists() {
        let _ = std::fs::remove_file(&backup_path);
    }
    if active_path.exists() {
        std::fs::rename(&active_path, &backup_path)
            .map_err(|e| SelfUpdateError::IoError(e.to_string()))?;
    }
    if let Err(err) = std::fs::rename(&staged_path, &active_path) {
        if backup_path.exists() {
            let _ = std::fs::rename(&backup_path, &active_path);
        }
        return Err(SelfUpdateError::IoError(err.to_string()));
    }

    Ok(UpdateTransactionReceipt {
        active_path,
        backup_path,
        verified_sha256_hex: actual_hex,
    })
}

pub(crate) fn rollback_transactional_binary_update(
    receipt: &UpdateTransactionReceipt,
) -> Result<(), SelfUpdateError> {
    if !receipt.backup_path.exists() {
        return Err(SelfUpdateError::IoError("backup_missing".to_owned()));
    }
    if receipt.active_path.exists() {
        let _ = std::fs::remove_file(&receipt.active_path);
    }
    std::fs::rename(&receipt.backup_path, &receipt.active_path)
        .map_err(|e| SelfUpdateError::IoError(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pid_lineage_blocks_agent_and_descendant_self_approval() {
        let mut parents = HashMap::new();
        parents.insert(100, 1); // Tauri UI
        parents.insert(200, 1); // daemon
        parents.insert(300, 200); // agent root
        parents.insert(301, 300); // child shell
        parents.insert(302, 301); // grandchild helper
        let mut agents = HashSet::new();
        agents.insert(300);

        let guard = ProcessLineageGuard::new(parents, agents);
        assert_eq!(
            guard.verify_approval_caller(100),
            ApprovalOriginDecision::AllowedHumanOrigin { caller_pid: 100 }
        );
        assert_eq!(
            guard.verify_approval_caller(302),
            ApprovalOriginDecision::DeniedSelfApproval {
                caller_pid: 302,
                ancestor_agent_pid: 300
            }
        );
    }

    #[test]
    fn egress_policy_blocks_ssrf_and_unlisted_hosts() {
        let policy = EgressProxyPolicy::new(vec!["api.openai.com".to_owned()]);
        assert_eq!(policy.evaluate("https", "api.openai.com", 443), EgressDecision::Allow);
        assert_eq!(
            policy.evaluate("https", "169.254.169.254", 443),
            EgressDecision::Deny {
                reason: "blocked_private_or_metadata_ip"
            }
        );
        assert_eq!(
            policy.evaluate("https", "localhost", 443),
            EgressDecision::Deny {
                reason: "blocked_local_hostname"
            }
        );
        assert_eq!(
            policy.evaluate("file", "api.openai.com", 443),
            EgressDecision::Deny {
                reason: "disallowed_scheme"
            }
        );
        assert_eq!(
            policy.evaluate("https", "evil.example", 443),
            EgressDecision::Deny {
                reason: "host_not_allowlisted"
            }
        );
    }

    #[test]
    fn transactional_updater_verifies_hash_swaps_and_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let active = dir.path().join("litecoworkd.exe");
        std::fs::write(&active, b"old-binary-v1").unwrap();

        let new_bytes = b"new-binary-v2";
        let digest = hex::encode(Sha256::digest(new_bytes));
        let manifest = UpdateManifest {
            version: (1, 1, 0),
            expected_sha256_hex: digest,
            binary_name: "litecoworkd.exe".to_owned(),
        };

        // Downgrade / equal version rejected
        assert!(matches!(
            apply_transactional_binary_update(dir.path(), (1, 1, 0), &manifest, new_bytes),
            Err(SelfUpdateError::DowngradeRejected { .. })
        ));

        // Corrupt bytes rejected before touching active binary
        assert!(matches!(
            apply_transactional_binary_update(dir.path(), (1, 0, 0), &manifest, b"corrupt"),
            Err(SelfUpdateError::HashMismatch { .. })
        ));
        assert_eq!(std::fs::read(&active).unwrap(), b"old-binary-v1");

        // Valid upgrade swaps atomically and rollback restores previous version
        let receipt =
            apply_transactional_binary_update(dir.path(), (1, 0, 0), &manifest, new_bytes).unwrap();
        assert_eq!(std::fs::read(&active).unwrap(), b"new-binary-v2");
        rollback_transactional_binary_update(&receipt).unwrap();
        assert_eq!(std::fs::read(&active).unwrap(), b"old-binary-v1");
    }
}
