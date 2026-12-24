/**
 * Wave 6C: Transparent MCP Apps Inline-View (`io.modelcontextprotocol/ui`)
 * iframe descriptor & origin guard, plus QuotaPool/Model-Ladder HUD formatter.
 */

export const MCP_UI_CAPABILITY_ID = "io.modelcontextprotocol/ui";

export interface McpInlineViewDescriptor {
  capability: typeof MCP_UI_CAPABILITY_ID;
  serverId: string;
  resourceUri: string;
  mimeType: "text/html+mcp" | "application/vnd.mcp.ui+json";
  sandbox: string;
  bridgeChannelId: string;
}

export function createMcpInlineViewDescriptor(
  serverId: string,
  resourceUri: string,
  mimeType: string,
): McpInlineViewDescriptor | null {
  if (!serverId.trim()) return null;
  if (!resourceUri.startsWith("ui://") && !resourceUri.startsWith("mcp-ui://")) {
    return null;
  }
  if (resourceUri.includes("..") || resourceUri.includes("\\")) {
    return null;
  }
  if (mimeType !== "text/html+mcp" && mimeType !== "application/vnd.mcp.ui+json") {
    return null;
  }
  return {
    capability: MCP_UI_CAPABILITY_ID,
    serverId: serverId.trim(),
    resourceUri,
    mimeType,
    sandbox: "allow-scripts allow-forms",
    bridgeChannelId: `mcp-ui:${serverId.trim()}:${resourceUri}`,
  };
}

export function isAllowedMcpBridgeOrigin(origin: string): boolean {
  return origin === "null" || origin === "tauri://localhost" || origin.startsWith("http://127.0.0.1:");
}

export type ModelTierLabel = "Cheap" | "Balanced" | "Best";

export interface QuotaLadderHudBadge {
  label: string;
  severity: "healthy" | "warning" | "critical";
}

export function formatQuotaLadderBadge(
  utilizationPct: number,
  tier: ModelTierLabel,
  autoStopTriggered: boolean,
): QuotaLadderHudBadge {
  const pct = Math.max(0, Math.min(100, Math.round(utilizationPct)));
  if (autoStopTriggered || pct >= 98) {
    return { label: `${tier} · ${pct}% (Auto-Stop)`, severity: "critical" };
  }
  if (pct >= 90) {
    return { label: `${tier} · ${pct}% (Failover)`, severity: "warning" };
  }
  return { label: `${tier} · ${pct}%`, severity: "healthy" };
}
