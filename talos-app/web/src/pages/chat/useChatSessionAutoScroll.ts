import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ChatRenderBlock } from "@/shared/types/ui";

function nearBottom(viewport: HTMLDivElement) {
  return viewport.scrollHeight - viewport.scrollTop - viewport.clientHeight < 80;
}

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
  const lastFollowTop = useRef<number | null>(null);
  const [readingHistory, setReadingHistory] = useState(false);
  const currentSessionIdRef = useRef(sessionId);
  const prependAnchorRef = useRef<{ sessionId: string; firstBlock: string | undefined; id: string; top: number } | null>(null);
  const scrollFrameRef = useRef<number | null>(null);

  const scheduleScrollToBottom = useCallback(() => {
    if (scrollFrameRef.current !== null) {
      return;
    }
    scrollFrameRef.current = window.requestAnimationFrame(() => {
      scrollFrameRef.current = null;
      const viewport = viewportRef.current;
      if (viewport && stickToBottomRef.current) {
        viewport.scrollTop = viewport.scrollHeight;
        lastFollowTop.current = viewport.scrollTop;
      }
    });
  }, []);

  const followLatest = useCallback(() => {
    prependAnchorRef.current = null;
    stickToBottomRef.current = true;
    setReadingHistory(false);
    scheduleScrollToBottom();
  }, [scheduleScrollToBottom]);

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
    // A programmatic scroll event can arrive after another layout change.
    if (stickToBottomRef.current && viewport.scrollTop === lastFollowTop.current) return;
    lastFollowTop.current = null;
    if (prependAnchorRef.current) preserveHistoryPosition();
    stickToBottomRef.current = nearBottom(viewport);
    setReadingHistory(!stickToBottomRef.current);
  }

  useEffect(() => {
    const content = contentRef.current;
    if (!content || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(() => {
      const viewport = viewportRef.current;
      if (viewport?.clientHeight && !stickToBottomRef.current && !prependAnchorRef.current && nearBottom(viewport)) {
        followLatest();
      } else {
        scheduleScrollToBottom();
      }
    });
    observer.observe(content);
    if (viewportRef.current) observer.observe(viewportRef.current);
    return () => observer.disconnect();
  }, [followLatest, scheduleScrollToBottom]);

  useLayoutEffect(() => {
    if (currentSessionIdRef.current !== sessionId) {
      followLatest();
    }
    const anchor = prependAnchorRef.current;
    if (anchor && anchor.sessionId === sessionId && anchor.firstBlock !== blocks[0]?.id) {
      const element = Array.from(viewportRef.current?.querySelectorAll<HTMLElement>("[data-history-anchor]") ?? [])
        .find(element => element.dataset.historyAnchor === anchor.id);
      if (element && viewportRef.current) viewportRef.current.scrollTop += element.getBoundingClientRect().top - anchor.top;
      prependAnchorRef.current = null;
    } else if (anchor && !isLoadingOlderHistory) {
      prependAnchorRef.current = null;
      const viewport = viewportRef.current;
      if (viewport && anchor.sessionId === sessionId && nearBottom(viewport)) followLatest();
    }
    currentSessionIdRef.current = sessionId;
    scheduleScrollToBottom();
    return () => {
      if (scrollFrameRef.current !== null) {
        window.cancelAnimationFrame(scrollFrameRef.current);
        scrollFrameRef.current = null;
      }
    };
  }, [blocks, isStreaming, streamError, sessionId, isLoadingOlderHistory, followLatest, scheduleScrollToBottom]);

  return { contentRef, endRef, followLatest, handleScroll, preserveHistoryPosition, readingHistory, viewportRef };
}
