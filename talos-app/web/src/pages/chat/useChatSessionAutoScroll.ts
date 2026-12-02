import { useEffect, useLayoutEffect, useRef } from "react";
import type { ChatRenderBlock } from "@/shared/types/ui";

/** Follow new execution output unless the reader deliberately scrolls away. */
export function useChatSessionAutoScroll({
  blocks, isStreaming, sessionId, streamError, isLoadingOlderHistory = false,
}: {
  blocks: ChatRenderBlock[];
  isStreaming: boolean;
  sessionId: string;
  streamError?: string;
  isLoadingOlderHistory?: boolean;
}) {
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const endRef = useRef<HTMLDivElement | null>(null);
  const stickToBottomRef = useRef(true);
  const currentSessionIdRef = useRef(sessionId);
  const prependAnchorRef = useRef<{ sessionId: string; firstBlock: string | undefined; id: string; top: number } | null>(null);
  const scrollFrameRef = useRef<number | null>(null);

  function scheduleScrollToBottom() {
    if (scrollFrameRef.current !== null) {
      return;
    }
    scrollFrameRef.current = window.requestAnimationFrame(() => {
      scrollFrameRef.current = null;
      const viewport = viewportRef.current;
      if (viewport && stickToBottomRef.current) {
        viewport.scrollTop = viewport.scrollHeight;
      }
    });
  }

  function followLatest() {
    prependAnchorRef.current = null;
    stickToBottomRef.current = true;
    scheduleScrollToBottom();
  }

  function preserveHistoryPosition() {
    const viewport = viewportRef.current;
    if (!viewport) return;
    const top = viewport.getBoundingClientRect().top;
    const anchors = Array.from(viewport.querySelectorAll<HTMLElement>("[data-history-anchor]"));
    const anchor = [...anchors].reverse().find(element => element.getBoundingClientRect().top <= top + 24) ?? anchors[0];
    if (anchor) {
      prependAnchorRef.current = { sessionId, firstBlock: blocks[0]?.id, id: anchor.dataset.historyAnchor!, top: anchor.getBoundingClientRect().top };
      stickToBottomRef.current = false;
    }
  }

  function handleScroll(viewport: HTMLDivElement) {
    if (prependAnchorRef.current) preserveHistoryPosition();
    stickToBottomRef.current =
      viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 80;
  }

  useEffect(() => {
    const content = contentRef.current;
    if (!content || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(scheduleScrollToBottom);
    observer.observe(content);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    if (currentSessionIdRef.current !== sessionId) {
      stickToBottomRef.current = true;
    }
    const anchor = prependAnchorRef.current;
    if (anchor && anchor.sessionId === sessionId && anchor.firstBlock !== blocks[0]?.id) {
      const element = Array.from(viewportRef.current?.querySelectorAll<HTMLElement>("[data-history-anchor]") ?? [])
        .find(element => element.dataset.historyAnchor === anchor.id);
      if (element && viewportRef.current) viewportRef.current.scrollTop += element.getBoundingClientRect().top - anchor.top;
      prependAnchorRef.current = null;
    } else if (anchor && (anchor.sessionId !== sessionId || !isLoadingOlderHistory)) {
      prependAnchorRef.current = null;
    }
    currentSessionIdRef.current = sessionId;
    scheduleScrollToBottom();
    return () => {
      if (scrollFrameRef.current !== null) {
        window.cancelAnimationFrame(scrollFrameRef.current);
        scrollFrameRef.current = null;
      }
    };
  }, [blocks, isStreaming, streamError, sessionId, isLoadingOlderHistory]);

  return { contentRef, endRef, followLatest, handleScroll, preserveHistoryPosition, viewportRef };
}
