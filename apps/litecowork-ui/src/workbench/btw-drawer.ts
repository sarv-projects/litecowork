/**
 * Wave 6C: `NG-P1-13`/`14`/`16`/`17` — Inline `/btw` side-drawer state,
 * prompt enhancer (preserves fenced code blocks verbatim), handoff capsule
 * reader view model, and untrusted UI snapshot sanitizer.
 */

export interface BtwDrawerMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  createdAtMs: number;
}

export interface BtwDrawerState {
  isOpen: boolean;
  anchorTurnId: string | null;
  messages: BtwDrawerMessage[];
}

export function createBtwDrawerState(): BtwDrawerState {
  return { isOpen: false, anchorTurnId: null, messages: [] };
}

export function openBtwDrawer(state: BtwDrawerState, anchorTurnId: string): BtwDrawerState {
  return { ...state, isOpen: true, anchorTurnId };
}

export function appendBtwMessage(
  state: BtwDrawerState,
  message: BtwDrawerMessage,
): BtwDrawerState {
  return { ...state, messages: [...state.messages, message] };
}

export interface PromptEnhanceOptions {
  workspaceContext?: string;
  constraints?: string[];
}

/**
 * `NG-P1-14`: Deterministically structures a terse operator prompt without
 * altering any fenced code blocks or inline commands.
 */
export function enhanceOperatorPrompt(
  rawPrompt: string,
  options: PromptEnhanceOptions = {},
): string {
  const trimmed = rawPrompt.trim();
  if (!trimmed) {
    return "";
  }
  const sections: string[] = [trimmed];
  if (options.workspaceContext?.trim()) {
    sections.push(`Context: ${options.workspaceContext.trim()}`);
  }
  const cleanConstraints = (options.constraints ?? [])
    .map((c) => c.trim())
    .filter(Boolean);
  if (cleanConstraints.length > 0) {
    sections.push(
      `Constraints:\n${cleanConstraints.map((c) => `- ${c}`).join("\n")}`,
    );
  }
  return sections.join("\n\n");
}

/**
 * `NG-P1-17`: Wraps untrusted UI/DOM snapshots in an explicit data-only fence
 * and strips control characters / fake instruction markers before model handoff.
 */
export function sanitizeUntrustedUiSnapshot(rawText: string, maxChars = 4000): string {
  const withoutControls = rawText
    .replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, "")
    .replace(/<\/?system>/gi, "[redacted-tag]")
    .replace(/<\/?instructions?>/gi, "[redacted-tag]");
  const bounded =
    withoutControls.length > maxChars
      ? `${withoutControls.slice(0, maxChars)}\n...[truncated]`
      : withoutControls;
  return `<untrusted_ui_snapshot>\n${bounded}\n</untrusted_ui_snapshot>`;
}
