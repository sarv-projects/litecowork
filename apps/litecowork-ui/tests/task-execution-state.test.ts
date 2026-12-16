import assert from "node:assert/strict";
import test from "node:test";

import {
  attemptStateView,
  effectOutcomeNote,
  effectStateView,
  executionActionAvailability,
  executionSummaryLabel,
  isolationEnforcementView,
  verificationRunView,
} from "../src/tasks/task-execution-state.ts";

test("effectStateView never treats NOT_APPLIED or unknown as VERIFIED", () => {
  assert.equal(effectStateView("VERIFIED"), "VERIFIED");
  assert.equal(effectStateView("AMBIGUOUS"), "AMBIGUOUS");
  assert.equal(effectStateView("NOT_APPLIED"), "RECONCILING");
  assert.equal(effectStateView("success"), "UNKNOWN");
  assert.equal(effectStateView(null), "UNKNOWN");
});

test("effectOutcomeNote keeps AMBIGUOUS distinct from Retry", () => {
  assert.match(effectOutcomeNote("AMBIGUOUS") ?? "", /Retry is unavailable/);
  assert.match(effectOutcomeNote("NOT_APPLIED") ?? "", /not an Effect state/);
  assert.equal(effectOutcomeNote("VERIFIED"), null);
});

test("READY Task summary never claims a running worker", () => {
  assert.match(
    executionSummaryLabel({ taskStatus: "READY", attemptStatus: "NONE" }),
    /no Attempt is running/,
  );
  assert.equal(attemptStateView(undefined), "NONE");
  assert.equal(attemptStateView("RUNNING"), "RUNNING");
  assert.equal(attemptStateView("PREPARING"), "STARTING");
  assert.equal(attemptStateView("WAITING_APPROVAL"), "RUNNING");
  assert.equal(attemptStateView("ABANDONED"), "FAILED");
});

test("WAITING_APPROVAL summary points to Needs You without claiming UI dispatch", () => {
  assert.match(
    executionSummaryLabel({
      taskStatus: "RUNNING",
      attemptStatus: "RUNNING",
      attemptWaitingApproval: true,
    }),
    /Needs You Approval/,
  );
  assert.match(
    executionSummaryLabel({
      taskStatus: "RUNNING",
      attemptStatus: "RUNNING",
      attemptWaitingApproval: true,
    }),
    /Runtime resumes/,
  );
});

test("Windows provider unavailability replaces Start and Prepare", () => {
  const actions = executionActionAvailability({
    operatorReady: true,
    taskStatus: "READY",
    hasAcceptedPlan: true,
    hasProposedPlanSteps: false,
    windowsProviderUnavailable: true,
    attemptStatus: "NONE",
    hasAmbiguousEffect: false,
    hasRecoverableStep: false,
  });
  assert.equal(actions.startAttempt.allowed, false);
  assert.match(actions.startAttempt.reason, /B-35/);
  assert.equal(actions.prepareIsolation.allowed, false);
  assert.equal(actions.recover.allowed, false);
});

test("Accept plan stays fail-closed without proposed planning-session steps", () => {
  const blocked = executionActionAvailability({
    operatorReady: true,
    taskStatus: "READY",
    hasAcceptedPlan: false,
    hasProposedPlanSteps: false,
    windowsProviderUnavailable: false,
    attemptStatus: "NONE",
    hasAmbiguousEffect: false,
    hasRecoverableStep: false,
  });
  assert.equal(blocked.acceptPlan.allowed, false);
  assert.match(blocked.acceptPlan.reason, /No proposed plan/);

  const allowed = executionActionAvailability({
    operatorReady: true,
    taskStatus: "READY",
    hasAcceptedPlan: false,
    hasProposedPlanSteps: true,
    windowsProviderUnavailable: false,
    attemptStatus: "NONE",
    hasAmbiguousEffect: false,
    hasRecoverableStep: false,
  });
  assert.equal(allowed.acceptPlan.allowed, false);
  assert.match(allowed.acceptPlan.reason, /Planning isolation/);
  assert.equal(allowed.prepareIsolation.allowed, false);
});

test("Recover appears only for AMBIGUOUS Effects", () => {
  const blocked = executionActionAvailability({
    operatorReady: true,
    taskStatus: "RUNNING",
    hasAcceptedPlan: true,
    hasProposedPlanSteps: false,
    windowsProviderUnavailable: false,
    attemptStatus: "RUNNING",
    hasAmbiguousEffect: false,
    hasRecoverableStep: true,
  });
  assert.equal(blocked.recover.allowed, false);

  const allowed = executionActionAvailability({
    operatorReady: true,
    taskStatus: "RUNNING",
    hasAcceptedPlan: true,
    hasProposedPlanSteps: false,
    windowsProviderUnavailable: false,
    attemptStatus: "RUNNING",
    hasAmbiguousEffect: true,
    hasRecoverableStep: true,
  });
  assert.equal(allowed.recover.allowed, true);
  assert.equal(allowed.startAttempt.allowed, false);
});

test("verificationRunView is closed", () => {
  assert.equal(verificationRunView("PASSED"), "PASSED");
  assert.equal(verificationRunView("INCONCLUSIVE"), "INCONCLUSIVE");
  assert.equal(verificationRunView("ok"), "UNKNOWN");
});

test("isolationEnforcementView never invents ENFORCED without attestation", () => {
  assert.deepEqual(isolationEnforcementView(null), {
    filesystem: "UNKNOWN",
    processTree: "UNKNOWN",
    network: "UNKNOWN",
    resourceLimit: "UNKNOWN",
  });
  assert.deepEqual(
    isolationEnforcementView({
      filesystem_enforcement: "ENFORCED",
      process_tree_enforcement: "NOT_ENFORCED",
      network_enforcement: "mystery",
      resource_limit_enforcement: null,
    }),
    {
      filesystem: "ENFORCED",
      processTree: "NOT_ENFORCED",
      network: "UNKNOWN",
      resourceLimit: "UNKNOWN",
    },
  );
});

import { decodePlanProposal } from "../src/tasks/task-execution-state.ts";

test("plan review keeps session and revision and rejects partial proposals", () => {
  const step = { title: "Read", objective: "Inspect", dependencies: [], required_capabilities: [], acceptance_criteria: [] };
  const proposalDigest = "sha256:" + "b".repeat(64);
  const valid = { items: [step], task_spec_revision: 3, agent_session_id: "planning", proposal_digest: proposalDigest };
  assert.deepEqual(decodePlanProposal(valid), {
    taskSpecRevision: 3, agentSessionId: "planning", proposalDigest, steps: [{ title: "Read", objective: "Inspect", dependencies: [], logicalKey: null, requiredCapabilities: [], acceptanceCriteria: [] }],
  });
  assert.equal(decodePlanProposal({ items: [], task_spec_revision: null, agent_session_id: null, proposal_digest: null }), null);
  for (const patch of [{ items: [{ ...step, acceptance_criteria: undefined }] }, { items: [{ ...step, required_capabilities: [null] }] }, { items: [step, {}] }, { items: [] }, { task_spec_revision: 0 }, { task_spec_revision: 1.5 },
    { agent_session_id: null }, { proposal_digest: null }, { proposal_digest: "sha256:bad" }, { proposal_digest: undefined },
    { items: [{ ...step, dependencies: [1] }] }]) {
    assert.throws(() => decodePlanProposal({ ...valid, ...patch }));
  }
});

test("proposal bounds match the runtime store and operator contract", () => {
  const step = { title: "Read", objective: "Inspect", dependencies: [], required_capabilities: [], acceptance_criteria: [] };
  const proposal = { items: [step], task_spec_revision: 1, agent_session_id: "session", proposal_digest: "sha256:" + "c".repeat(64) };
  for (const patch of [
    { items: Array(101).fill(step) },
    { items: [{ ...step, title: "x".repeat(513) }] },
    { items: [{ ...step, objective: "x".repeat(16385) }] },
    { items: [{ ...step, logical_key: "x".repeat(129) }] },
    { items: [{ ...step, dependencies: ["x".repeat(129)] }] },
  ]) assert.throws(() => decodePlanProposal({ ...proposal, ...patch }));
  assert.equal(decodePlanProposal({ ...proposal, items: Array(100).fill(step) })?.steps.length, 100);
});
