import { useState } from "react";

export type OnboardingTier = "RECOMMENDED" | "MORE";

export interface DiscoveredAgentStatus {
  id: string;
  display_name: string;
  tier: OnboardingTier;
  summary: string;
  installed: boolean;
  executable_path: string | null;
  acp_command: string;
  acp_args: string[];
  install_windows: string;
  install_unix: string;
  docs_url: string;
}

export function getInstallCommandForPlatform(
  agent: Pick<DiscoveredAgentStatus, "install_windows" | "install_unix">,
  platform: string = typeof navigator !== "undefined" ? navigator.platform : "Win32",
): string {
  return platform.toLowerCase().includes("win") ? agent.install_windows : agent.install_unix;
}

export function AgentOnboardingModal({
  agents,
  onRefresh,
  onSelectAgent,
  onClose,
}: {
  agents: DiscoveredAgentStatus[];
  onRefresh: () => Promise<void>;
  onSelectAgent: (agentId: string) => void;
  onClose: () => void;
}) {
  const [showMore, setShowMore] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const recommended = agents.filter((a) => a.tier === "RECOMMENDED");
  const more = agents.filter((a) => a.tier === "MORE");
  const installedCount = agents.filter((a) => a.installed).length;

  async function handleCopyInstall(agent: DiscoveredAgentStatus) {
    const cmd = getInstallCommandForPlatform(agent);
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      await navigator.clipboard.writeText(cmd);
    }
    setCopiedId(agent.id);
  }

  return (
    <section className="agent-onboarding-modal" aria-labelledby="agent-onboarding-title">
      <header className="agent-onboarding-header">
        <div>
          <div className="eyebrow">BYOA AGENT DISCOVERY</div>
          <h2 id="agent-onboarding-title">Connect or install an AI agent</h2>
          <p>
            {installedCount > 0
              ? `Detected ${installedCount} installed ACP-compatible agent(s) on this machine.`
              : "No ACP agents detected on PATH yet. Install one below using your existing subscription."}
          </p>
        </div>
        <div className="agent-onboarding-actions">
          <button type="button" onClick={() => void onRefresh()}>
            Re-scan PATH
          </button>
          <button type="button" onClick={onClose}>
            Close
          </button>
        </div>
      </header>

      <h3>Recommended</h3>
      <div className="agent-onboarding-grid">
        {recommended.map((agent) => (
          <article key={agent.id} className="agent-onboarding-card">
            <div className="agent-onboarding-card-head">
              <strong>{agent.display_name}</strong>
              <span className={agent.installed ? "badge-installed" : "badge-missing"}>
                {agent.installed ? "Installed" : "Not found"}
              </span>
            </div>
            <p>{agent.summary}</p>
            {agent.installed ? (
              <button type="button" onClick={() => onSelectAgent(agent.id)}>
                Use {agent.display_name}
              </button>
            ) : (
              <button type="button" onClick={() => void handleCopyInstall(agent)}>
                {copiedId === agent.id ? "Copied install command" : "Copy install command"}
              </button>
            )}
          </article>
        ))}
      </div>

      <div className="agent-onboarding-more-toggle">
        <button type="button" onClick={() => setShowMore((prev) => !prev)}>
          {showMore ? "Hide more agents" : `More... (${more.length})`}
        </button>
      </div>

      {showMore && (
        <div className="agent-onboarding-grid">
          {more.map((agent) => (
            <article key={agent.id} className="agent-onboarding-card">
              <div className="agent-onboarding-card-head">
                <strong>{agent.display_name}</strong>
                <span className={agent.installed ? "badge-installed" : "badge-missing"}>
                  {agent.installed ? "Installed" : "Not found"}
                </span>
              </div>
              <p>{agent.summary}</p>
              {agent.installed ? (
                <button type="button" onClick={() => onSelectAgent(agent.id)}>
                  Use {agent.display_name}
                </button>
              ) : (
                <button type="button" onClick={() => void handleCopyInstall(agent)}>
                  {copiedId === agent.id ? "Copied install command" : "Copy install command"}
                </button>
              )}
            </article>
          ))}
        </div>
      )}
    </section>
  );
}
