// @vitest-environment jsdom

import { act, render, renderHook } from "@testing-library/react";
import { QueryClient } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { MessageList } from "./MessageList";
import { buildSessionBlocks } from "@/features/chat/hooks/useSessionBlocks";
import { useSessionStreaming } from "@/features/chat/hooks/useSessionStreaming";
import { chatKeys } from "@/features/chat/hooks/chat-query-keys";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "@/features/chat/stream-events";
import {
  bindSubmissionAck,
  createRowIdentityLedger,
  registerLocalSubmission,
} from "@/features/chat/hooks/rowIdentityLedger";
import {
  historyTextItem,
  sessionHistory,
  userInputStarted,
} from "@/features/chat/__tests__/streaming-fixtures";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { createQueryWrapper } from "@/shared/test/query-wrapper";

const apiMocks = vi.hoisted(() => ({
  startTimelineTurn: vi.fn<typeof import("@/features/chat/api")["startTimelineTurn"]>(),
}));

vi.mock("@/features/chat/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/features/chat/api")>()),
  startTimelineTurn: apiMocks.startTimelineTurn,
}));

function buildBlocks(withHistory = false) {
  return buildSessionBlocks({
    sessionId: "sess-1",
    streamState: useAppStore.getState().streams["sess-1"],
    history: buildBlocksFromHistorySnapshot(
      withHistory
        ? sessionHistory([historyTextItem("input-1", "user_input", "input", "hello world")])
        : undefined,
    ),
    waitingResponseDetail: "waiting",
    waitingResponseTitle: "waiting",
    stoppingResponseDetail: "stopping",
    stoppingResponseTitle: "stopping",
  });
}

describe("MessageList row DOM identity stability", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1", { clearIdentities: true });
  });

  it("preserves the exact same DOM node across ACK-before-event -> messageStarted -> History takeover", () => {
    let rowIdentities = registerLocalSubmission(createRowIdentityLedger(), {
      clientMessageId: "client-dom-1",
      clientRequestId: "req-dom-1",
      visible: true,
    }).ledger;
    rowIdentities = bindSubmissionAck(rowIdentities, {
      clientMessageId: "client-dom-1",
      clientRequestId: "req-dom-1",
      messageId: "msg-input-1",
      visible: true,
    }).ledger;

    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello world",
      fileIds: [],
      clientMessageId: "client-dom-1",
      clientRequestId: "req-dom-1",
      serverMessageId: "msg-input-1",
      rowKey: "client-dom-1",
      phase: "accepted",
    });
    useAppStore.getState().setStreamMeta("sess-1", { rowIdentities, isStreaming: true });

    const { container, rerender } = render(
      <MessageList blocks={buildBlocks(false)} emptyDetail="" emptyTitle="" />,
    );
    const optimisticNode = container.querySelector('[data-history-anchor="client-dom-1"]');
    expect(optimisticNode).not.toBeNull();

    // Live messageStarted arrives
    applyStreamEvent("sess-1", userInputStarted("input-1", "hello world", 1));
    rerender(<MessageList blocks={buildBlocks(false)} emptyDetail="" emptyTitle="" />);
    expect(container.querySelectorAll("[data-history-anchor]")).toHaveLength(1);
    expect(container.querySelector('[data-history-anchor="client-dom-1"]')).toBe(optimisticNode);

    // History takes over after completion
    useAppStore.getState().setStreamMeta("sess-1", { isStreaming: false });
    rerender(<MessageList blocks={buildBlocks(true)} emptyDetail="" emptyTitle="" />);
    expect(container.querySelectorAll("[data-history-anchor]")).toHaveLength(1);
    expect(container.querySelector('[data-history-anchor="client-dom-1"]')).toBe(optimisticNode);
  });

  it("preserves the exact same DOM node across event-before-ACK -> ACK -> History takeover", () => {
    const registered = registerLocalSubmission(createRowIdentityLedger(), {
      clientMessageId: "client-dom-2",
      clientRequestId: "req-dom-2",
      visible: false,
    });
    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello world",
      fileIds: [],
      clientMessageId: "client-dom-2",
      clientRequestId: "req-dom-2",
      rowKey: "client-dom-2",
      phase: "local",
    });
    useAppStore.getState().setStreamMeta("sess-1", { rowIdentities: registered.ledger, isStreaming: true });

    // Live messageStarted arrives BEFORE ACK
    applyStreamEvent("sess-1", userInputStarted("input-1", "hello world", 1));
    const { container, rerender } = render(
      <MessageList blocks={buildBlocks(false)} emptyDetail="" emptyTitle="" />,
    );
    const liveNode = container.querySelector('[data-history-anchor="user-turn-1-msg-input-1"]');
    expect(liveNode).not.toBeNull();

    // Late ACK binds clientMessageId/clientRequestId to the already-visible rowKey
    const bound = bindSubmissionAck(useAppStore.getState().streams["sess-1"]?.rowIdentities, {
      clientMessageId: "client-dom-2",
      clientRequestId: "req-dom-2",
      messageId: "msg-input-1",
      turnId: "turn-1",
      visible: true,
    });
    useAppStore.getState().setStreamMeta("sess-1", { rowIdentities: bound.ledger });
    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello world",
      fileIds: [],
      clientMessageId: "client-dom-2",
      clientRequestId: "req-dom-2",
      serverMessageId: "msg-input-1",
      rowKey: bound.entry?.rowKey,
      phase: "completed",
    });
    rerender(<MessageList blocks={buildBlocks(false)} emptyDetail="" emptyTitle="" />);
    expect(container.querySelectorAll("[data-history-anchor]")).toHaveLength(1);
    expect(container.querySelector('[data-history-anchor="user-turn-1-msg-input-1"]')).toBe(liveNode);

    // History takes over after completion
    useAppStore.getState().setStreamMeta("sess-1", { isStreaming: false });
    rerender(<MessageList blocks={buildBlocks(true)} emptyDetail="" emptyTitle="" />);
    expect(container.querySelectorAll("[data-history-anchor]")).toHaveLength(1);
    expect(container.querySelector('[data-history-anchor="user-turn-1-msg-input-1"]')).toBe(liveNode);
  });

  it("preserves the exact same DOM node when History arrives before useSessionStreaming ACK", async () => {
    let resolveAck!: (messageId: string) => void;
    let triggerAccepted!: (messageId: string) => void;
    apiMocks.startTimelineTurn.mockReset().mockImplementationOnce((_request, onAccepted) => {
      triggerAccepted = onAccepted!;
      return new Promise<string>((resolve) => { resolveAck = resolve; });
    });

    const queryClient = new QueryClient({ defaultOptions: { mutations: { retry: false } } });
    const wrapper = createQueryWrapper(queryClient);
    const { result } = renderHook(() => useSessionStreaming("sess-1"), { wrapper });

    let sending!: Promise<void>;
    await act(() => {
      sending = result.current.sendText("hello world");
      return Promise.resolve();
    });

    // History arrives BEFORE startTimelineTurn ACK resolves (e.g. fast turn while disconnected)
    const scope = connectionScope(useAppStore.getState().connection);
    const historyData = sessionHistory([historyTextItem("input-1", "user_input", "input", "hello world")]);
    queryClient.setQueryData(chatKeys.sessionHistory(scope, "sess-1"), historyData);

    const { container, rerender } = render(
      <MessageList blocks={buildBlocks(true)} emptyDetail="" emptyTitle="" />,
    );
    const historyNode = container.querySelector('[data-history-anchor="user-turn-1-msg-input-1"]');
    expect(historyNode).not.toBeNull();

    // Real ACK callback fires late -> must preserve historyNode without remounting and clear pendingInput
    await act(async () => {
      triggerAccepted("msg-input-1");
      resolveAck("msg-input-1");
      await sending;
    });
    rerender(<MessageList blocks={buildBlocks(true)} emptyDetail="" emptyTitle="" />);
    expect(container.querySelectorAll("[data-history-anchor]")).toHaveLength(1);
    expect(container.querySelector('[data-history-anchor="user-turn-1-msg-input-1"]')).toBe(historyNode);
    expect(useAppStore.getState().streams["sess-1"]?.pendingInput).toBeUndefined();
  });
});
