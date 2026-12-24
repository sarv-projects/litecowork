export type ConversationAgentBindingOption = {
  agentBindingId: string;
  workspaceId: string;
  agentProfileId: string;
  enabled: boolean;
  leadEligible: boolean;
};

export type ConversationAgentProfileOption = {
  agentProfileId: string;
  displayName: string;
  providerKey: string;
  /**
   * Authoritative execution-eligibility projection when supplied by the
   * Runtime/catalog. Falls back to the pinned OpenCode dispatch arm when omitted.
   */
  executionEligible?: boolean;
  /** Optional explanation when this profile cannot execute Conversation turns. */
  unavailableReason?: string | null;
};

export type ConversationAgentChoice = {
  agentBindingId: string;
  label: string;
  selectable: boolean;
  unavailableReason?: string;
};

function isProfileExecutionEligible(profile: ConversationAgentProfileOption): boolean {
  if (typeof profile.executionEligible === "boolean") {
    return profile.executionEligible;
  }
  return profile.providerKey.trim().toUpperCase() === "OPENCODE";
}

/** Only current-workspace bindings that can lead a Conversation are selectable. */
export function buildConversationAgentChoices(
  workspaceId: string,
  bindings: readonly ConversationAgentBindingOption[],
  profiles: readonly ConversationAgentProfileOption[],
  currentBindingId: string | null,
): ConversationAgentChoice[] {
  const profilesById = new Map(profiles.map(profile => [profile.agentProfileId, profile]));
  const profileNames = new Map(profiles.map(profile => [
    profile.agentProfileId,
    profile.displayName.trim(),
  ]));
  const dispatchableProfileIds = new Set(profiles
    .filter(isProfileExecutionEligible)
    .map(profile => profile.agentProfileId));
  const seenBindingIds = new Set<string>();
  const eligible = bindings.filter(binding => {
    if (binding.workspaceId !== workspaceId
      || !binding.enabled
      || !binding.leadEligible
      || !dispatchableProfileIds.has(binding.agentProfileId)
      || !binding.agentBindingId
      || seenBindingIds.has(binding.agentBindingId)) return false;
    seenBindingIds.add(binding.agentBindingId);
    return true;
  });
  const baseNames = eligible.map(binding =>
    profileNames.get(binding.agentProfileId) || `Agent · ${binding.agentBindingId}`,
  );
  const nameCounts = new Map<string, number>();
  for (const name of baseNames) nameCounts.set(name, (nameCounts.get(name) ?? 0) + 1);
  const choices: ConversationAgentChoice[] = eligible.map((binding, index) => {
    const name = baseNames[index]!;
    return {
      agentBindingId: binding.agentBindingId,
      label: (nameCounts.get(name) ?? 0) > 1 ? `${name} · ${binding.agentBindingId}` : name,
      selectable: true,
    };
  });
  if (currentBindingId && !eligible.some(binding => binding.agentBindingId === currentBindingId)) {
    const currentBinding = bindings.find(binding => binding.agentBindingId === currentBindingId);
    const currentProfile = currentBinding ? profilesById.get(currentBinding.agentProfileId) : undefined;
    const reason = currentProfile?.unavailableReason?.trim();
    choices.push({
      agentBindingId: currentBindingId,
      label: "Unavailable selected agent",
      selectable: false,
      ...(reason ? { unavailableReason: reason } : {}),
    });
  }
  return choices.sort((left, right) => left.label.localeCompare(right.label));
}
