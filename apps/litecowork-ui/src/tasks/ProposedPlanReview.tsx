import type { PlanProposal } from "./task-execution-state.ts";

export function ProposedPlanReview({ proposal }: { proposal: PlanProposal }) {
  return (
    <section aria-label="Proposed plan" className="task-proposal-review">
      <h4>Proposed plan</h4>
      <p className="task-detail-note">
        Task specification {proposal.taskSpecRevision} / {proposal.steps.length} {proposal.steps.length === 1 ? "step" : "steps"}.
        {" "}This preview does not start work.
      </p>
      <details>
        <summary>Planning session</summary>
        <code><bdi>{proposal.agentSessionId}</bdi></code>
      </details>
      <ol>
        {proposal.steps.map((step, index) => (
          <li key={index}>
            <strong><bdi>{step.title}</bdi></strong>
            {step.logicalKey && <small>Step ID: <bdi>{step.logicalKey}</bdi></small>}
            <p dir="auto">{step.objective}</p>
            {step.requiredCapabilities.map((cap, i) => (
              <small key={i}>Requires: <bdi>{cap.semantic_requirement}</bdi>
                {cap.operation_ids.length > 0 && <bdi> ({cap.operation_ids.join(", ")})</bdi>}
              </small>
            ))}
            {step.acceptanceCriteria.map((rule, i) => (
              <small key={i}>{rule.mandatory ? "Required" : "Optional"} ({rule.required_evidence}): <bdi>{rule.description}</bdi></small>
            ))}
            {!!step.dependencies?.length && (
              <small>Depends on: <bdi>{step.dependencies.join(", ")}</bdi></small>
            )}
          </li>
        ))}
      </ol>
    </section>
  );
}
