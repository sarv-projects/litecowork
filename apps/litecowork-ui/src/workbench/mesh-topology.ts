/**
 * Wave 7: Platform Scale & V2 Mesh UI view helpers — peer health status,
 * fair-share lane utilization, and enterprise policy lock badges.
 */

export type PeerHealthStatus = "online" | "degraded" | "offline";

export interface MeshPeerSummary {
  peerId: string;
  online: boolean;
  latencyMs: number;
  activeJobs: number;
  maxJobs: number;
}

export function classifyMeshPeerHealth(peer: MeshPeerSummary): PeerHealthStatus {
  if (!peer.online || peer.maxJobs <= 0) {
    return "offline";
  }
  const utilization = peer.activeJobs / peer.maxJobs;
  if (peer.latencyMs >= 250 || utilization >= 0.9) {
    return "degraded";
  }
  return "online";
}

export function computeLaneUtilizationPct(activeLanes: number, maxLanes: number): number {
  if (maxLanes <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((activeLanes / maxLanes) * 100)));
}

export function formatOrgPolicyBanner(
  maxAutonomyLevel: number,
  remoteMeshAllowed: boolean,
): string {
  const meshText = remoteMeshAllowed ? "Mesh offload enabled" : "Local-only execution";
  return `Org policy active · Max autonomy L${maxAutonomyLevel} · ${meshText}`;
}
