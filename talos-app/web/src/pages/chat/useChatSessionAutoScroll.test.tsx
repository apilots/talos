// @vitest-environment jsdom
import { act, cleanup, render, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useChatSessionAutoScroll } from "./useChatSessionAutoScroll";
import type { ChatRenderBlock } from "@/shared/types/ui";

describe("useChatSessionAutoScroll", () => {
  const frames = new Map<number, FrameRequestCallback>();
  let nextFrame = 0;
  let resize = () => {};
  beforeEach(() => {
    frames.clear();
    nextFrame = 0;
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      frames.set(++nextFrame, callback);
      return nextFrame;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => frames.delete(id));
    vi.stubGlobal("ResizeObserver", class {
      constructor(callback: () => void) { resize = callback; }
      observe() {}
      disconnect() {}
    });
  });
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
  });
  function flushFrame() {
    const callbacks = [...frames.values()];
    frames.clear();
    act(() => callbacks.forEach(callback => callback(0)));
  }
  it("follows execution, respects reading history, and follows an explicit local submission", () => {
    const { result, rerender } = renderHook(
      ({ streaming, blocks }) => useChatSessionAutoScroll({
        blocks, isStreaming: streaming, sessionId: "session-1",
      }),
      { initialProps: { streaming: false, blocks: [] as ChatRenderBlock[] } },
    );
    const viewport = document.createElement("div");
    Object.defineProperty(viewport, "scrollHeight", { configurable: true, value: 900 });
    Object.defineProperty(viewport, "clientHeight", { value: 400 });
    result.current.viewportRef.current = viewport;
    const blocks: ChatRenderBlock[] = [{
      id: "user-1", kind: "user", text: "Prompt", fileIds: [], live: true,
    }];
    rerender({ streaming: true, blocks });
    expect(viewport.scrollTop).toBe(0);
    flushFrame();
    expect(viewport.scrollTop).toBe(900);
    expect(result.current.readingHistory).toBe(false);
    Object.defineProperty(viewport, "scrollHeight", { configurable: true, value: 1200 });
    rerender({ streaming: true, blocks: [...blocks] });
    flushFrame();
    expect(viewport.scrollTop).toBe(1200);
    viewport.scrollTop = 100;
    act(() => result.current.handleScroll(viewport));
    rerender({ streaming: true, blocks: [...blocks] });
    flushFrame();
    expect(viewport.scrollTop).toBe(100);
    rerender({ streaming: false, blocks });
    flushFrame();
    expect(viewport.scrollTop).toBe(100);
    expect(result.current.readingHistory).toBe(true);
    act(() => result.current.followLatest());
    expect(result.current.readingHistory).toBe(false);
    rerender({ streaming: true, blocks: [...blocks] });
    flushFrame();
    expect(viewport.scrollTop).toBe(1200);
  });

  it("retains the reading anchor when an observed Turn starts during an older-page prepend", () => {
    const current: ChatRenderBlock = { id: "current", kind: "user", text: "Current", fileIds: [] };
    const { result, rerender } = renderHook(({ blocks, streaming }) => useChatSessionAutoScroll({
      blocks, isStreaming: streaming, sessionId: "session",
    }), { initialProps: { blocks: [current], streaming: false } });
    const viewport = document.createElement("div");
    const anchor = document.createElement("div");
    anchor.dataset.historyAnchor = current.id;
    viewport.append(anchor);
    Object.defineProperty(viewport, "scrollHeight", { value: 2000 });
    Object.defineProperty(viewport, "clientHeight", { value: 400 });
    let top = 40;
    vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({ top }) as DOMRect);
    result.current.viewportRef.current = viewport;
    viewport.scrollTop = 30;
    act(() => { result.current.handleScroll(viewport); result.current.preserveHistoryPosition(); });
    top = 640;
    rerender({ blocks: [{ ...current, id: "older" }, current], streaming: true });
    flushFrame();
    expect(viewport.scrollTop).toBe(630);
  });

  it("does not follow an observed Turn start while the reader is away from the bottom", () => {
    const { result, rerender } = renderHook(({ streaming }) => useChatSessionAutoScroll({
      blocks: [], isStreaming: streaming, sessionId: "session",
    }), { initialProps: { streaming: false } });
    const viewport = document.createElement("div");
    Object.defineProperty(viewport, "scrollHeight", { value: 2000 });
    Object.defineProperty(viewport, "clientHeight", { value: 400 });
    result.current.viewportRef.current = viewport;
    viewport.scrollTop = 100;
    act(() => result.current.handleScroll(viewport));
    rerender({ streaming: true });
    flushFrame();
    expect(viewport.scrollTop).toBe(100);
  });

  it("coalesces resize and content updates, respects a pending scroll-away, and cancels on switching or unmount", () => {
    let scroll!: ReturnType<typeof useChatSessionAutoScroll>;
    function View({ sessionId, blocks }: { sessionId: string; blocks: ChatRenderBlock[] }) {
      scroll = useChatSessionAutoScroll({ blocks, isStreaming: true, sessionId });
      return <div ref={scroll.viewportRef}><div ref={scroll.contentRef} /></div>;
    }
    const view = render(<View sessionId="first" blocks={[]} />);
    const viewport = scroll.viewportRef.current!;
    const height = vi.fn(() => 1200);
    Object.defineProperty(viewport, "scrollHeight", { get: height });
    Object.defineProperty(viewport, "clientHeight", { value: 400 });
    act(() => { resize(); resize(); });
    view.rerender(<View sessionId="first" blocks={[]} />);
    act(() => resize());
    expect(height).not.toHaveBeenCalled();
    expect(frames.size).toBe(1);
    flushFrame();
    expect(height).toHaveBeenCalledTimes(1);
    expect(viewport.scrollTop).toBe(1200);

    act(() => resize());
    viewport.scrollTop = 100;
    act(() => scroll.handleScroll(viewport));
    const reads = height.mock.calls.length;
    flushFrame();
    expect(height).toHaveBeenCalledTimes(reads);
    expect(viewport.scrollTop).toBe(100);

    height.mockReturnValue(530);
    act(() => resize());
    expect(scroll.readingHistory).toBe(false);
    height.mockReturnValue(1200);
    flushFrame();
    expect(viewport.scrollTop).toBe(1200);
    viewport.scrollTop = 50;
    act(() => scroll.handleScroll(viewport));
    expect(scroll.readingHistory).toBe(true);
    act(() => resize());
    const previousFrame = [...frames.keys()][0];
    view.rerender(<View sessionId="second" blocks={[]} />);
    expect(scroll.readingHistory).toBe(false);
    expect(frames.has(previousFrame)).toBe(false);
    expect(frames.size).toBe(1);
    flushFrame();
    expect(viewport.scrollTop).toBe(1200);
    act(() => resize());
    view.unmount();
    expect(frames.size).toBe(0);
  });
});

it("keeps the visible Turn at the same position when older history is prepended", () => {
  const { result, rerender } = renderHook(({ blocks }) => useChatSessionAutoScroll({ blocks, isStreaming: false, sessionId: "session" }), {
    initialProps: { blocks: [{ id: "current", kind: "user", text: "Current", fileIds: [] }] as ChatRenderBlock[] },
  });
  const viewport = document.createElement("div");
  const anchor = document.createElement("div");
  anchor.dataset.historyAnchor = "current";
  viewport.append(anchor);
  let top = 40;
  vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({ top }) as DOMRect);
  result.current.viewportRef.current = viewport;
  viewport.scrollTop = 30;
  act(() => result.current.preserveHistoryPosition());
  top = 640;
  rerender({ blocks: [
    { id: "older", kind: "user", text: "Older", fileIds: [] },
    { id: "current", kind: "user", text: "Current", fileIds: [] },
  ] });
  expect(viewport.scrollTop).toBe(630);
});

it("releases the reading anchor when an older-page request fails without prepending", () => {
  const current: ChatRenderBlock = { id: "current", kind: "user", text: "Current", fileIds: [] };
  const { result, rerender } = renderHook(({ blocks, loading }) => useChatSessionAutoScroll({
    blocks, isStreaming: false, sessionId: "session", isLoadingOlderHistory: loading,
  }), { initialProps: { blocks: [current], loading: false } });
  const viewport = document.createElement("div");
  const anchor = document.createElement("div");
  anchor.dataset.historyAnchor = current.id;
  viewport.append(anchor);
  Object.defineProperty(viewport, "scrollHeight", { value: 2000 });
  Object.defineProperty(viewport, "clientHeight", { value: 400 });
  let top = 40;
  vi.spyOn(anchor, "getBoundingClientRect").mockImplementation(() => ({ top }) as DOMRect);
  const readAnchors = vi.spyOn(viewport, "querySelectorAll");
  result.current.viewportRef.current = viewport;
  viewport.scrollTop = 30;
  act(() => result.current.preserveHistoryPosition());
  rerender({ blocks: [current], loading: true });
  rerender({ blocks: [current], loading: false });
  readAnchors.mockClear();
  act(() => result.current.handleScroll(viewport));
  expect(readAnchors).not.toHaveBeenCalled();
  top = 640;
  rerender({ blocks: [{ ...current, id: "replacement" }, current], loading: false });
  expect(viewport.scrollTop).toBe(30);
});
