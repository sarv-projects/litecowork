import { memo, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RichResponseView } from "../presentation/RichResponseView";
import { parseRichPresentationResponse, type ValidatedRichPresentation } from "../presentation/rich-presentation";
import { richPresentationCacheKey, type ConversationMessageView } from "./conversation-view";
import type { ConversationAgentBindingOption, ConversationAgentProfileOption } from "./conversation-agent-selection";

export type ConversationStarterCard = {
  readonly id: string;
  readonly title: string;
  readonly description: string;
  readonly prompt: string;
  readonly icon: "research" | "create" | "learn" | "build" | "tasks" | "assistant";
};

export const CONVERSATION_STARTER_CARDS: readonly ConversationStarterCard[] = [
  {
    id: "research",
    title: "Research",
    description: "Compare options, summarize sources, or unpack a topic",
    prompt: "Help me research and compare the key options for ",
    icon: "research",
  },
  {
    id: "create",
    title: "Create",
    description: "Draft writing, outlines, messages, or fresh ideas",
    prompt: "Help me draft a clear, concise ",
    icon: "create",
  },
  {
    id: "learn",
    title: "Learn",
    description: "Break down a concept step by step with examples",
    prompt: "Explain the core concepts and practical examples of ",
    icon: "learn",
  },
  {
    id: "build",
    title: "Build",
    description: "Plan a feature, review code, or troubleshoot an issue",
    prompt: "Help me design and structure ",
    icon: "build",
  },
  {
    id: "get-things-done",
    title: "Get things done",
    description: "Turn notes into a prioritized plan or checklist",
    prompt: "Turn these notes into a clear, prioritized action plan:\n",
    icon: "tasks",
  },
  {
    id: "personal-assistant",
    title: "Daily coworker",
    description: "Organize priorities, prep for meetings, or draft replies",
    prompt: "Help me prepare and organize my next steps for ",
    icon: "assistant",
  },
];

export function StarterCardIcon({ kind }: { kind: ConversationStarterCard["icon"] }) {
  switch (kind) {
    case "research":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" />
        </svg>
      );
    case "create":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M12 20h9" />
          <path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z" />
        </svg>
      );
    case "learn":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M2 6.5 12 3l10 3.5-10 3.5L2 6.5Z" />
          <path d="M6 8.5v5.5c0 1.8 2.7 3 6 3s6-1.2 6-3V8.5" />
        </svg>
      );
    case "build":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="m8 6-6 6 6 6" />
          <path d="m16 6 6 6-6 6" />
          <path d="m14 4-4 16" />
        </svg>
      );
    case "tasks":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="m9 11 3 3L22 4" />
          <path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11" />
        </svg>
      );
    case "assistant":
      return (
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M12 3 14.2 8.8 20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2L12 3Z" />
        </svg>
      );
  }
}

export function messageText(message: ConversationMessageView): string {
  return message.content.map(block => block.kind === "TEXT" ? block.text : "Attachment").join("\n");
}

export function semanticText(message: ConversationMessageView): string {
  return message.content.filter((block): block is { kind: "TEXT"; text: string } => block.kind === "TEXT").map(block => block.text).join("\n");
}

export function agentMonogram(label: string): string {
  const words = label.trim().split(/[\s·\-_/]+/).filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0] ?? ""}${words[1][0] ?? ""}`.toUpperCase();
}

export function shortTimeLabel(value: string): string | null {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  return date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

export function timeLabel(value: string): string {
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? "Saved conversation" : date.toLocaleString();
}

export const ConversationProducerLabel = memo(function ConversationProducerLabel({
  message,
  bindings,
  profiles,
}: {
  message: ConversationMessageView;
  bindings: readonly ConversationAgentBindingOption[];
  profiles: readonly ConversationAgentProfileOption[];
}) {
  if (message.role !== "AGENT") return null;
  const binding = message.agent_binding_id
    ? bindings.find(candidate => candidate.agentBindingId === message.agent_binding_id)
    : undefined;
  const profile = binding && profiles.find(candidate => candidate.agentProfileId === binding.agentProfileId);
  const label = !message.agent_binding_id
    ? "Unknown agent"
    : profile?.displayName.trim() || `Unknown agent · ${message.agent_binding_id}`;
  const isKnown = Boolean(profile?.displayName.trim());
  const monogram = isKnown ? agentMonogram(label) : "?";
  const timestamp = shortTimeLabel(message.created_at);
  return (
    <div className="conversation-producer-header">
      <span className={`conversation-producer-monogram${isKnown ? "" : " is-unknown"}`} aria-hidden="true">
        {monogram}
      </span>
      <span
        className="conversation-producer-label"
        aria-label={message.agent_binding_id ? `Response from ${label}` : undefined}
      >
        {label}
      </span>
      {timestamp && (
        <time
          className="conversation-producer-time"
          dateTime={message.created_at}
          title={timeLabel(message.created_at)}
        >
          {timestamp}
        </time>
      )}
    </div>
  );
});

export const ConversationMessageContent = memo(function ConversationMessageContent({ workspaceId, conversationId, message, autoLoadRich, presentationEpoch, richPresentationEnabled }: {
  workspaceId: string;
  conversationId: string;
  message: ConversationMessageView;
  autoLoadRich: boolean;
  presentationEpoch: number;
  richPresentationEnabled: boolean;
}) {
  const element = useRef<HTMLDivElement | null>(null);
  const [requestedKey, setRequestedKey] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const [loadState, setLoadState] = useState<{ key: string; status: "LOADING" | "READY" | "FAILED" } | null>(null);
  const [loadedPresentation, setLoadedPresentation] = useState<{ key: string; presentation: ValidatedRichPresentation } | null>(null);
  const reference = message.rich_presentation;
  const presentationId = reference?.presentation_id ?? null;
  const semanticContentDigest = reference?.semantic_content_digest ?? null;
  const text = semanticText(message);
  const immutableCacheKey = richPresentationCacheKey(workspaceId, conversationId, message.message_id, reference);
  const cacheKey = immutableCacheKey === null ? null : `${immutableCacheKey}\u0000${presentationEpoch}`;
  const requested = cacheKey !== null && requestedKey === cacheKey;
  const status = cacheKey === null || loadState?.key !== cacheKey ? "IDLE" : loadState.status;
  const presentation = cacheKey !== null && loadedPresentation?.key === cacheKey ? loadedPresentation.presentation : null;

  useEffect(() => {
    if (!richPresentationEnabled || !autoLoadRich || cacheKey === null || !element.current || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        setRequestedKey(current => current === cacheKey ? current : cacheKey);
        observer.disconnect();
      }
    }, { rootMargin: "320px" });
    observer.observe(element.current);
    return () => observer.disconnect();
  }, [autoLoadRich, cacheKey, richPresentationEnabled]);

  const shouldLoad = Boolean(richPresentationEnabled && cacheKey && requested);
  useEffect(() => {
    if (!richPresentationEnabled || !shouldLoad || !reference || !presentationId || !semanticContentDigest || cacheKey === null || status !== "IDLE") return;
    let current = true;
    setLoadState({ key: cacheKey, status: "LOADING" });
    void invoke<unknown>("get_rich_presentation", {
      workspaceId,
      conversationId,
      messageId: message.message_id,
      presentationId,
      semanticContentDigest,
    }).then(async value => {
      const parsed = await parseRichPresentationResponse(value, {
        workspaceId,
        conversationId,
        messageId: message.message_id,
        presentationId: reference.presentation_id,
        schemaVersion: reference.schema_version,
        rendererContractVersion: reference.renderer_contract_version,
        semanticContentDigest,
        documentDigest: reference.document_digest,
        documentSizeBytes: reference.document_size_bytes,
      }, text);
      if (!current) return;
      const boundPresentation = parsed?.presentationId === presentationId ? parsed : null;
      if (boundPresentation) setLoadedPresentation({ key: cacheKey, presentation: boundPresentation });
      else setLoadedPresentation(currentValue => currentValue?.key === cacheKey ? null : currentValue);
      setLoadState({ key: cacheKey, status: boundPresentation ? "READY" : "FAILED" });
    }).catch(() => {
      if (current) setLoadState({ key: cacheKey, status: "FAILED" });
    });
    return () => { current = false; };
  // The key contains stable immutable bindings instead of the ref object or current
  // viewport eligibility. Live projection merges allocate fresh objects, and an
  // auto-load message may move out of the recent viewport set while its fetch is in
  // flight; neither event should strand its state at LOADING.
  // `status` is intentionally omitted: IDLE -> LOADING must not cancel itself.
  }, [cacheKey, conversationId, message.message_id, presentationId, requestedKey, retry, richPresentationEnabled, semanticContentDigest, text, workspaceId]);

  useEffect(() => {
    if (!richPresentationEnabled) {
      setLoadedPresentation(null);
      setLoadState(null);
      setRequestedKey(null);
      return;
    }
    setLoadedPresentation(current => current?.key === cacheKey ? current : null);
    setLoadState(current => current?.key === cacheKey ? current : null);
    setRequestedKey(current => current === cacheKey ? current : null);
  }, [cacheKey, richPresentationEnabled]);

  if (!reference || message.role !== "AGENT") return <div className="conversation-message-body">{messageText(message)}</div>;
  const availability = reference.availability;
  const canFetch = richPresentationEnabled && availability === "AVAILABLE";
  return <div className="conversation-message-body" ref={element}>
    <RichResponseView semanticText={text || messageText(message)} presentation={presentation} richPresentationEnabled={richPresentationEnabled} />
    {richPresentationEnabled && !presentation && canFetch && status === "IDLE" && !shouldLoad && <button type="button" className="conversation-rich-load" onClick={() => cacheKey && setRequestedKey(cacheKey)}>Show formatted response</button>}
    {richPresentationEnabled && status === "LOADING" && <p className="conversation-rich-status" role="status">Loading formatted response…</p>}
    {richPresentationEnabled && status === "FAILED" && <p className="conversation-rich-status" role="note">Formatted view unavailable; the complete text response is still shown. <button type="button" onClick={() => { if (!cacheKey) return; setLoadState(null); setRequestedKey(cacheKey); setRetry(value => value + 1); }}>Retry</button></p>}
    {richPresentationEnabled && !canFetch && <p className="conversation-rich-status" role="note">Formatted view unavailable; the complete text response is still shown.</p>}
  </div>;
});

export type ConversationAgentBindingPage = {
  items: ConversationAgentBindingOption[];
  nextCursor: string | null;
};

export type ConversationAgentProfilePage = {
  items: ConversationAgentProfileOption[];
  nextCursor: string | null;
};

export type ConversationAgentCatalogStatus = "LOADING" | "READY" | "FAILED" | "OFFLINE";
export type ConversationAgentMutationNotice = {
  conversationId: string;
  status: "SAVING" | "SAVED" | "FAILED";
  message: string;
};
