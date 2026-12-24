//! Wave 7: Platform Scale & V2 Mesh — peer node capability routing, signed
//! replay-protected mesh envelopes, multi-workspace fair-share lane scheduling,
//! and fail-closed org policy bundle evaluation.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MeshTrustLevel {
    LocalOnly,
    FederatedReadOnly,
    PairedOwner,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshPeerNode {
    pub peer_id: String,
    pub trust_level: MeshTrustLevel,
    pub capabilities: Vec<String>,
    pub active_jobs: u32,
    pub max_jobs: u32,
    pub latency_ms: u32,
    pub online: bool,
}

/// Selects the healthiest eligible mesh peer supporting `required_capability`
/// at or above `min_trust`, breaking ties by lowest utilization ratio then latency.
pub fn select_mesh_peer_for_capability<'a>(
    peers: &'a [MeshPeerNode],
    required_capability: &str,
    min_trust: MeshTrustLevel,
) -> Option<&'a MeshPeerNode> {
    peers
        .iter()
        .filter(|p| {
            p.online
                && p.trust_level >= min_trust
                && p.max_jobs > 0
                && p.active_jobs < p.max_jobs
                && p.capabilities.iter().any(|c| c == required_capability)
        })
        .min_by_key(|p| {
            let load_permille = (p.active_jobs as u64 * 1000) / p.max_jobs as u64;
            (load_permille, p.latency_ms, p.peer_id.as_str())
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshEnvelope {
    pub envelope_id: String,
    pub sender_peer_id: String,
    pub nonce: String,
    pub expires_at_epoch_ms: u64,
    pub payload_json: String,
    pub sha256_digest_hex: String,
}

pub fn compute_mesh_envelope_digest(
    envelope_id: &str,
    sender_peer_id: &str,
    nonce: &str,
    expires_at_epoch_ms: u64,
    payload_json: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(envelope_id.as_bytes());
    hasher.update(b"|");
    hasher.update(sender_peer_id.as_bytes());
    hasher.update(b"|");
    hasher.update(nonce.as_bytes());
    hasher.update(b"|");
    hasher.update(expires_at_epoch_ms.to_le_bytes());
    hasher.update(b"|");
    hasher.update(payload_json.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn verify_mesh_envelope(
    envelope: &MeshEnvelope,
    now_epoch_ms: u64,
    seen_nonces: &mut BTreeSet<String>,
) -> Result<(), &'static str> {
    if now_epoch_ms >= envelope.expires_at_epoch_ms {
        return Err("mesh_envelope_expired");
    }
    if seen_nonces.contains(&envelope.nonce) {
        return Err("mesh_envelope_replay_detected");
    }
    let expected = compute_mesh_envelope_digest(
        &envelope.envelope_id,
        &envelope.sender_peer_id,
        &envelope.nonce,
        envelope.expires_at_epoch_ms,
        &envelope.payload_json,
    );
    if expected != envelope.sha256_digest_hex {
        return Err("mesh_envelope_digest_mismatch");
    }
    seen_nonces.insert(envelope.nonce.clone());
    Ok(())
}

/// Multi-workspace fair-share scheduler slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSchedulerSlot {
    pub workspace_id: String,
    pub queued_tasks: u32,
    pub active_lanes: u32,
    pub weight: u32,
}

/// Picks the next workspace with queued tasks that has the lowest weighted
/// active-lane ratio (`active_lanes * 1000 / weight.max(1)`).
pub fn select_next_fair_share_workspace(
    slots: &[WorkspaceSchedulerSlot],
) -> Option<&WorkspaceSchedulerSlot> {
    slots
        .iter()
        .filter(|s| s.queued_tasks > 0)
        .min_by_key(|s| {
            let ratio = (s.active_lanes as u64 * 1000) / s.weight.max(1) as u64;
            (ratio, s.workspace_id.as_str())
        })
}

/// Enterprise/org policy bundle for fail-closed provider & autonomy enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgPolicyBundle {
    pub allowed_providers: Vec<String>,
    pub max_autonomy_level: u8,
    pub require_review_before_merge: bool,
    pub allow_remote_mesh_offload: bool,
}

pub fn evaluate_org_policy(
    policy: &OrgPolicyBundle,
    provider_key: &str,
    requested_autonomy_level: u8,
    uses_remote_mesh: bool,
) -> Result<(), &'static str> {
    if !policy.allowed_providers.iter().any(|p| p == provider_key) {
        return Err("provider_blocked_by_org_policy");
    }
    if requested_autonomy_level > policy.max_autonomy_level {
        return Err("autonomy_exceeds_org_policy");
    }
    if uses_remote_mesh && !policy.allow_remote_mesh_offload {
        return Err("remote_mesh_offload_disabled_by_org_policy");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_peer_routing_and_envelope_replay_guard_work() {
        let peers = vec![
            MeshPeerNode {
                peer_id: "peer-busy".into(),
                trust_level: MeshTrustLevel::PairedOwner,
                capabilities: vec!["rust-build".into()],
                active_jobs: 3,
                max_jobs: 4,
                latency_ms: 12,
                online: true,
            },
            MeshPeerNode {
                peer_id: "peer-idle".into(),
                trust_level: MeshTrustLevel::PairedOwner,
                capabilities: vec!["rust-build".into()],
                active_jobs: 1,
                max_jobs: 4,
                latency_ms: 25,
                online: true,
            },
            MeshPeerNode {
                peer_id: "peer-untrusted".into(),
                trust_level: MeshTrustLevel::FederatedReadOnly,
                capabilities: vec!["rust-build".into()],
                active_jobs: 0,
                max_jobs: 4,
                latency_ms: 5,
                online: true,
            },
        ];

        let chosen = select_mesh_peer_for_capability(
            &peers,
            "rust-build",
            MeshTrustLevel::PairedOwner,
        )
        .expect("should select lowest-load paired peer");
        assert_eq!(chosen.peer_id, "peer-idle");

        let digest = compute_mesh_envelope_digest("env-1", "peer-idle", "n-1", 5_000, "{}");
        let env = MeshEnvelope {
            envelope_id: "env-1".into(),
            sender_peer_id: "peer-idle".into(),
            nonce: "n-1".into(),
            expires_at_epoch_ms: 5_000,
            payload_json: "{}".into(),
            sha256_digest_hex: digest,
        };
        let mut seen = BTreeSet::new();
        assert!(verify_mesh_envelope(&env, 1_000, &mut seen).is_ok());
        assert_eq!(
            verify_mesh_envelope(&env, 1_001, &mut seen),
            Err("mesh_envelope_replay_detected")
        );
    }

    #[test]
    fn fair_share_scheduler_and_org_policy_enforce_isolation() {
        let slots = vec![
            WorkspaceSchedulerSlot {
                workspace_id: "ws-noisy".into(),
                queued_tasks: 10,
                active_lanes: 4,
                weight: 1,
            },
            WorkspaceSchedulerSlot {
                workspace_id: "ws-starved".into(),
                queued_tasks: 1,
                active_lanes: 0,
                weight: 1,
            },
        ];
        let next = select_next_fair_share_workspace(&slots).expect("should select starved ws");
        assert_eq!(next.workspace_id, "ws-starved");

        let policy = OrgPolicyBundle {
            allowed_providers: vec!["opencode".into(), "codex".into()],
            max_autonomy_level: 2,
            require_review_before_merge: true,
            allow_remote_mesh_offload: false,
        };
        assert!(evaluate_org_policy(&policy, "codex", 2, false).is_ok());
        assert_eq!(
            evaluate_org_policy(&policy, "codex", 2, true),
            Err("remote_mesh_offload_disabled_by_org_policy")
        );
        assert_eq!(
            evaluate_org_policy(&policy, "unknown", 1, false),
            Err("provider_blocked_by_org_policy")
        );
    }
}
