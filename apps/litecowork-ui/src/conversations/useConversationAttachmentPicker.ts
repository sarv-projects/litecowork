import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  classifyAttachmentCursor,
  mergeAttachmentCandidates,
  type AttachmentCandidate,
} from "./conversation-attachments";

export interface AttachmentPickerState {
  status: "LOADING" | "READY" | "FAILED";
  items: AttachmentCandidate[];
  nextCursor: string | null;
  loadingMore: boolean;
  moreFailed: boolean;
  cursorStalled: boolean;
}

export function useConversationAttachmentPicker(params: {
  workspaceId: string;
  selectedId: string | null;
  attachmentPickerEnabled: boolean;
}) {
  const { workspaceId, selectedId, attachmentPickerEnabled } = params;

  const [pickerOpen, setPickerOpen] = useState(false);
  const [pickerState, setPickerState] = useState<AttachmentPickerState>({
    status: "LOADING",
    items: [],
    nextCursor: null,
    loadingMore: false,
    moreFailed: false,
    cursorStalled: false,
  });

  const pickerGeneration = useRef(0);
  const pickerMoreRequest = useRef<{ generation: number; cursor: string } | null>(null);
  const consumedPickerCursors = useRef(new Set<string>());
  const pickerScopeKey = JSON.stringify([workspaceId, selectedId ?? "__new_chat_draft__"]);
  const pickerScopeRef = useRef(pickerScopeKey);
  pickerScopeRef.current = pickerScopeKey;

  const attachmentPickerTriggerRef = useRef<HTMLButtonElement>(null);
  const attachmentPickerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    pickerGeneration.current += 1;
    pickerMoreRequest.current = null;
    consumedPickerCursors.current.clear();
    setPickerOpen(false);
    setPickerState({
      status: "LOADING",
      items: [],
      nextCursor: null,
      loadingMore: false,
      moreFailed: false,
      cursorStalled: false,
    });
  }, [pickerScopeKey]);

  const openPicker = () => {
    if (!workspaceId || !attachmentPickerEnabled) return;
    const generation = pickerGeneration.current + 1;
    pickerGeneration.current = generation;
    pickerMoreRequest.current = null;
    consumedPickerCursors.current.clear();
    const scopeKey = pickerScopeKey;
    setPickerOpen(true);
    setPickerState({
      status: "LOADING",
      items: [],
      nextCursor: null,
      loadingMore: false,
      moreFailed: false,
      cursorStalled: false,
    });
    invoke<{ items: AttachmentCandidate[]; nextCursor: string | null }>("list_resources", { workspaceId, cursor: null })
      .then(page => {
        if (generation !== pickerGeneration.current || scopeKey !== pickerScopeRef.current) return;
        const cursorStatus = classifyAttachmentCursor(null, page.nextCursor, []);
        setPickerState({
          status: "READY",
          items: mergeAttachmentCandidates([], page.items, workspaceId),
          nextCursor: cursorStatus === "MORE" ? page.nextCursor : null,
          loadingMore: false,
          moreFailed: false,
          cursorStalled: cursorStatus === "STALLED",
        });
      })
      .catch(() => {
        if (generation !== pickerGeneration.current || scopeKey !== pickerScopeRef.current) return;
        setPickerState({
          status: "FAILED",
          items: [],
          nextCursor: null,
          loadingMore: false,
          moreFailed: false,
          cursorStalled: false,
        });
      });
  };

  const closePicker = useCallback((restoreFocus = false) => {
    pickerGeneration.current += 1;
    pickerMoreRequest.current = null;
    setPickerOpen(false);
    if (restoreFocus) {
      window.requestAnimationFrame(() => {
        attachmentPickerTriggerRef.current?.focus();
      });
    }
  }, []);

  useEffect(() => {
    if (!pickerOpen) return;
    const frame = window.requestAnimationFrame(() => {
      const dialog = attachmentPickerRef.current;
      if (!dialog) return;
      const firstFocusable = dialog.querySelector<HTMLElement>("button:not(:disabled)");
      (firstFocusable ?? dialog).focus();
    });
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        closePicker(true);
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        target &&
        !attachmentPickerRef.current?.contains(target) &&
        !attachmentPickerTriggerRef.current?.contains(target)
      ) {
        closePicker(false);
      }
    };
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.cancelAnimationFrame(frame);
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [pickerOpen, closePicker]);

  const loadMorePickerFiles = async () => {
    const cursor = pickerState.nextCursor;
    if (!workspaceId || !cursor || pickerMoreRequest.current) return;
    const generation = pickerGeneration.current;
    const scopeKey = pickerScopeKey;
    const request = { generation, cursor };
    pickerMoreRequest.current = request;
    setPickerState(current => ({ ...current, loadingMore: true, moreFailed: false }));
    try {
      const page = await invoke<{ items: AttachmentCandidate[]; nextCursor: string | null }>("list_resources", { workspaceId, cursor });
      if (generation !== pickerGeneration.current || scopeKey !== pickerScopeRef.current) return;
      const cursorStatus = classifyAttachmentCursor(cursor, page.nextCursor, [...consumedPickerCursors.current, cursor]);
      consumedPickerCursors.current.add(cursor);
      setPickerState(current => ({
        ...current,
        status: "READY",
        items: mergeAttachmentCandidates(current.items, page.items, workspaceId),
        nextCursor: cursorStatus === "MORE" ? page.nextCursor : null,
        loadingMore: false,
        moreFailed: false,
        cursorStalled: cursorStatus === "STALLED",
      }));
    } catch {
      if (generation !== pickerGeneration.current || scopeKey !== pickerScopeRef.current) return;
      setPickerState(current => ({ ...current, loadingMore: false, moreFailed: true }));
    } finally {
      if (pickerMoreRequest.current === request) pickerMoreRequest.current = null;
    }
  };

  return {
    pickerOpen,
    pickerState,
    attachmentPickerTriggerRef,
    attachmentPickerRef,
    openPicker,
    closePicker,
    loadMorePickerFiles,
  };
}
