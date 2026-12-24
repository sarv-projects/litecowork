import { useDeferredValue, useEffect, useRef, useState, type RefObject } from "react";
import type { TransientTurn } from "../presentation/presentation-stream";
import type { ConversationSnapshotView } from "./conversation-view";
import { contentSignature, isAtBottom, scrollFollowDecision } from "./conversation-turn-state";
import { MeasuredHeightCache } from "./semantic-windowing";

const SEMANTIC_WINDOW_THRESHOLD = 60;

export function useConversationScroll(params: {
  selectionKey: string | null;
  currentSnapshot: ConversationSnapshotView | null;
  transientTurns: TransientTurn[];
  isTurnRunning: boolean;
  streamContainerRef: RefObject<HTMLDivElement | null>;
  composerTextareaRef: RefObject<HTMLTextAreaElement | null>;
  setShowNewMessages: (show: boolean) => void;
}) {
  const {
    selectionKey,
    currentSnapshot,
    transientTurns,
    isTurnRunning,
    streamContainerRef,
    composerTextareaRef,
    setShowNewMessages,
  } = params;

  const atBottomRef = useRef(true);
  const lastContentSignatureRef = useRef<string | null>(null);
  const followScrollSelectionKey = useRef<string | null>(null);
  const wasOccupyingRef = useRef(false);
  const heightCacheRef = useRef<MeasuredHeightCache | null>(null);
  if (heightCacheRef.current === null) {
    heightCacheRef.current = new MeasuredHeightCache(128);
  }
  const [streamScrollTop, setStreamScrollTop] = useState(0);
  const [streamViewportHeight, setStreamViewportHeight] = useState(800);
  const deferredScrollTop = useDeferredValue(streamScrollTop);

  const onStreamScroll = () => {
    const element = streamContainerRef.current;
    if (!element) return;
    const atBottom = isAtBottom(element);
    atBottomRef.current = atBottom;
    if (atBottom) setShowNewMessages(false);
    if ((currentSnapshot?.messages?.length ?? 0) > SEMANTIC_WINDOW_THRESHOLD) {
      setStreamScrollTop(element.scrollTop);
      if (element.clientHeight > 0 && element.clientHeight !== streamViewportHeight) {
        setStreamViewportHeight(element.clientHeight);
      }
    }
  };

  const scrollToBottom = (behavior: ScrollBehavior = "auto") => {
    const element = streamContainerRef.current;
    if (!element) return;
    element.scrollTo({ top: element.scrollHeight, behavior });
    atBottomRef.current = true;
    setShowNewMessages(false);
  };

  const contentIds = (currentSnapshot?.messages ?? []).map(message => message.message_id);
  const transientLength = transientTurns.reduce((total, turn) => total + turn.text.length, 0);
  const signature = contentSignature(contentIds, transientLength);

  useEffect(() => {
    if (followScrollSelectionKey.current !== selectionKey) {
      // A different Conversation starts at the bottom without an indicator.
      followScrollSelectionKey.current = selectionKey;
      lastContentSignatureRef.current = signature;
      atBottomRef.current = true;
      setShowNewMessages(false);
      scrollToBottom();
      return;
    }
    if (lastContentSignatureRef.current === signature) return;
    lastContentSignatureRef.current = signature;
    const selection = typeof window !== "undefined" ? window.getSelection?.() : null;
    const decision = scrollFollowDecision({
      wasAtBottom: atBottomRef.current,
      hasNewContent: true,
      selectionActive: Boolean(selection && !selection.isCollapsed && selection.toString().length > 0),
    });
    if (decision === "FOLLOW") scrollToBottom();
    else if (decision === "INDICATE") setShowNewMessages(true);
  }, [signature, selectionKey]); // eslint-disable-line react-hooks/exhaustive-deps

  // When a turn leaves the composer fence, return focus to the composer (Stop's accessibility contract).
  useEffect(() => {
    if (wasOccupyingRef.current && !isTurnRunning) composerTextareaRef.current?.focus();
    wasOccupyingRef.current = isTurnRunning;
  }, [isTurnRunning, composerTextareaRef]);

  return {
    heightCacheRef,
    deferredScrollTop,
    streamViewportHeight,
    onStreamScroll,
    scrollToBottom,
  };
}
