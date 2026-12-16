import type { components } from "../api/operator-api.ts";

type Step = components["schemas"]["PlannedStep"];
export type AcceptPlanStepInput = {
  title: string;
  objective: string;
  logicalKey?: string | null;
  dependencies?: string[];
  requiredCapabilities: Step["required_capabilities"];
  acceptanceCriteria: Step["acceptance_criteria"];
};

// Wire conversion only. Producer authority and admission remain server-owned.
export function buildPlanSubmission(revision: number, proposalDigest: string, steps: AcceptPlanStepInput[]):
  components["schemas"]["SubmitPlanRequest"] {
  const invalid = (): never => { throw new Error("Review a complete, current plan before submitting."); };
  if (!Number.isSafeInteger(revision) || revision < 1 || !/^sha256:[a-f0-9]{64}$/.test(proposalDigest)
    || !steps.length || steps.length > 100) return invalid();
  const graph = new Map<string, string[]>();
  const mapped = steps.map((step): Step => {
    if (!Array.isArray(step.requiredCapabilities) || !Array.isArray(step.acceptanceCriteria)
      || step.requiredCapabilities.length > 32 || step.acceptanceCriteria.length > 32) return invalid();
    const key = step.logicalKey;
    const deps = [...(step.dependencies ?? [])];
    if (!key?.trim() || graph.has(key) || !step.title.trim() || !step.objective.trim()
      || new Set(deps).size !== deps.length) return invalid();
    graph.set(key, deps);
    return {
      logical_key: key, title: step.title, objective: step.objective,
      depends_on_logical_keys: deps,
      required_capabilities: step.requiredCapabilities,
      acceptance_criteria: step.acceptanceCriteria,
    };
  });
  const visiting = new Set<string>();
  const resolved = new Set<string>();
  function visit(key: string): void {
    if (resolved.has(key)) return;
    const deps = graph.get(key);
    if (!deps || visiting.has(key)) return invalid();
    visiting.add(key);
    deps.forEach(visit);
    visiting.delete(key);
    resolved.add(key);
  }
  for (const key of graph.keys()) visit(key);
  return { task_spec_revision: revision, proposal_digest: proposalDigest, steps: mapped };
}
