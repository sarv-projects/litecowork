import assert from "node:assert/strict";
import test from "node:test";

import {
  classifyMeshPeerHealth,
  computeLaneUtilizationPct,
  formatOrgPolicyBanner,
} from "../src/workbench/mesh-topology.ts";

test("Wave 7 mesh peer health, fair-share utilization, and org policy banner", () => {
  assert.equal(
    classifyMeshPeerHealth({
      peerId: "p1",
      online: true,
      latencyMs: 20,
      activeJobs: 1,
      maxJobs: 4,
    }),
    "online",
  );
  assert.equal(
    classifyMeshPeerHealth({
      peerId: "p2",
      online: true,
      latencyMs: 300,
      activeJobs: 1,
      maxJobs: 4,
    }),
    "degraded",
  );
  assert.equal(
    classifyMeshPeerHealth({
      peerId: "p3",
      online: false,
      latencyMs: 10,
      activeJobs: 0,
      maxJobs: 4,
    }),
    "offline",
  );

  assert.equal(computeLaneUtilizationPct(3, 4), 75);
  assert.equal(computeLaneUtilizationPct(0, 0), 0);
  assert.equal(
    formatOrgPolicyBanner(2, false),
    "Org policy active · Max autonomy L2 · Local-only execution",
  );
});
