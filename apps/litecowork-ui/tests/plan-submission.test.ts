import test from "node:test";
import assert from "node:assert/strict";
import { buildPlanSubmission } from "../src/tasks/plan-submission.ts";

const a = { requiredCapabilities: [], acceptanceCriteria: [], logicalKey: "a", title: "Collect", objective: "Read" };
const b = { ...a, logicalKey: "b", dependencies: ["a"] };
test("wire dependencies use logical keys and never grant producer authority", () => {
  const result = buildPlanSubmission(3, "sha256:" + "a".repeat(64), [b, a]);
  assert.deepEqual(Object.keys(result).sort(), ["proposal_digest", "steps", "task_spec_revision"]);
  assert.equal(result.proposal_digest, "sha256:" + "a".repeat(64));
  assert.deepEqual(result.steps[0], {
    title: "Collect", objective: "Read", logical_key: "b", depends_on_logical_keys: ["a"],
    required_capabilities: [], acceptance_criteria: [],
  });
});
test("invalid proposal graph cannot reach IPC", () => {
  const digest = "sha256:" + "d".repeat(64);
  for (const steps of [[], [a,a], [b], [{...a, logicalKey:null}], [a,{...b,dependencies:["a","a"]}],
    [b,{...a,dependencies:["b"]}], [{...a,dependencies:["a"]}]]) {
    assert.throws(() => buildPlanSubmission(1, digest, steps));
  }
  assert.throws(() => buildPlanSubmission(0, digest, [a]));
  assert.throws(() => buildPlanSubmission(1, "sha256:bad", [a]));
});

import { decodePlanProposal } from "../src/tasks/task-execution-state.ts";

test("proposal review preserves capability scope and evidence criteria through conversion", () => {
  const caps = [{ semantic_requirement: "Read", operation_ids: ["read"], resource_scope: { operation_ids: ["read"] } }];
  const criteria = [{ criterion_id: "proof", description: "Check totals", required_evidence: "VERIFIED", mandatory: true }];
  const plan = decodePlanProposal({ task_spec_revision: 3, agent_session_id: "planner",
    proposal_digest: "sha256:" + "e".repeat(64),
    items: [{ title: "Inspect", objective: "Check", logical_key: "a", dependencies: [],
      required_capabilities: caps, acceptance_criteria: criteria }] });
  assert.ok(plan);
  const body = buildPlanSubmission(plan.taskSpecRevision, plan.proposalDigest, plan.steps);
  assert.deepEqual(body.steps[0].required_capabilities, caps);
  assert.deepEqual(body.steps[0].acceptance_criteria, criteria);
  assert.equal("agent_session_id" in body, false);
});
