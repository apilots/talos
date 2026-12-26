// @vitest-environment jsdom
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { QueryClient } from "@tanstack/react-query";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProtocol, TalosApiError, TalosStreamTerminatedError, type SessionHistoryResponse, type TimelineEvent } from "@talos/sdk-browser";
import { getTimelineEventsMocks, historyOptions, resetTimelineEventsTest, cleanupTimelineEventsTest } from "./useSessionTimelineEvents.test-support";
import { useSessionTimelineEvents } from "./useSessionTimelineEvents";
import { runningTurn } from "../__tests__/running-turn-fixture";
import { sessionHistory, textDelta, turnCompleted, userInputStarted, withMessage } from "../__tests__/streaming-fixtures";
import { appendHistoryNotice, appendHistoryTurn } from "../session-history-pages";
import { restoreActiveTurn } from "../stream-events";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { chatKeys } from "./chat-query-keys";
import { useSessionHistoryQuery } from "./useSessionHistoryQuery";

const api = getTimelineEventsMocks();
beforeEach(() => {
  resetTimelineEventsTest();
  vi.useFakeTimers();
  api.subscribeTimelineEvents.mockImplementation(() => new Promise(() => undefined));
});
afterEach(() => { cleanup(); cleanupTimelineEventsTest(); });

it("commits a terminal before the next Turn in the same burst without reloading History", async () => {
  restoreActiveTurn("sess-1", runningTurn());
  let history: SessionHistoryResponse = { data: [], nextCursor: "older", lastStableEventId: null };
  renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, vi.fn(), undefined, {
    ...historyOptions,
    onCompletedTurn: (turn, id) => { history = appendHistoryTurn(history, turn, id); },
    onNotice: notice => { history = appendHistoryNotice(history, notice)!; },
  }));
  const onEvent = api.subscribeTimelineEvents.mock.calls[0][1];
  const options = api.subscribeTimelineEvents.mock.calls[0][4]!;
  await act(async () => { options.onOpen?.(); await Promise.resolve(); });
  act(() => {
    onEvent(textDelta("answer", " tail", 10));
    onEvent(turnCompleted(11));
    // A metadata notification must not discard the queued preceding terminal.
    options.onActiveTurnChanged?.({ sessionId: "sess-1", state: { activeTurn: runningTurn({ identity: { sessionId: "sess-1", turnId: "turn-2" } }), latestEventId: "ev_12" } });
    onEvent(withMessage(userInputStarted("next", "Next question", 12), "msg-next", "turn-2"));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(history.data).toHaveLength(1);
  expect(history.data[0]).toMatchObject({ identity: { turnId: "turn-1" }, result: {
    status: "completed", result: { messages: [{ blocks: [{ content: { data: { text: "base tail" } } }] }] },
  } });
  expect(history.nextCursor).toBe("older");
  expect(history.lastStableEventId).toBe("ev_11");
  expect(useAppStore.getState().streams["sess-1"]?.activeTurnId).toBe("turn-2");
  const notice: TimelineEvent = {
    eventId: "ev_13", eventSeq: 13, persistedAt: 13,
    event: { type: "systemNotice", data: { identity: { sessionId: "sess-1", turnId: "turn-1" }, occurredAt: 13,
      notice: { level: "warning", content: { type: "error", data: { code: "internalError", message: "Usage warning", localization: null } } } } },
  };
  act(() => { onEvent(notice); onEvent(notice); });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(history.data[0].notices).toEqual([notice]);
  expect(api.getSessionHistory).not.toHaveBeenCalled();
});

it("cancels queued terminals synchronously when clear restarts observation", async () => {
  restoreActiveTurn("sess-1", runningTurn());
  const commit = vi.fn();
  const { result } = renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, undefined, undefined, { ...historyOptions, onCompletedTurn: commit }));
  act(() => {
    const onEvent = api.subscribeTimelineEvents.mock.calls[0][1];
    onEvent(textDelta("answer", " tail", 10));
    onEvent(turnCompleted(11));
    result.current.retryTimeline();
    useAppStore.getState().resetStream("sess-1");
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(commit).not.toHaveBeenCalled();
  expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBeUndefined();
});

it("retains next-Turn provenance arriving before its first event without inheriting the preceding origin", async () => {
  const first = { messageId: "msg-first", origin: { type: "goal" as const, goalId: "goal-first", objectiveRevision: 1 } };
  const next = { messageId: "msg-next", origin: { type: "goal" as const, goalId: "goal-next", objectiveRevision: 2 } };
  restoreActiveTurn("sess-1", runningTurn({ automationInput: first }));
  const completed: SessionHistoryResponse["data"] = [];
  renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, undefined, undefined,
    { ...historyOptions, onCompletedTurn: turn => completed.push(turn) }));
  const options = api.subscribeTimelineEvents.mock.calls[0][4]!;
  const onEvent = api.subscribeTimelineEvents.mock.calls[0][1];
  act(() => {
    options.onActiveTurnChanged?.({ sessionId: "sess-1", state: {
      activeTurn: { automationInput: next, identity: { sessionId: "sess-1", turnId: "turn-2" },
        initialMessageId: "msg-next", state: "running", lastEventId: "ev_12", updatedAt: 12, cancellationRequested: false }, latestEventId: "ev_12",
    } });
    onEvent(turnCompleted(10));
    onEvent(withMessage(userInputStarted("next", "Next question", 12), "msg-next", "turn-2"));
    onEvent({ ...turnCompleted(13), event: { type: "agent", data: { ...turnCompleted(13).event.data, identity: { sessionId: "sess-1", turnId: "turn-2" } } } });
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(completed.map(turn => turn.automationInput)).toEqual([first, next]);
});

it("carries a placement notice before the completed Turn without reloading History", async () => {
  restoreActiveTurn("sess-1", runningTurn());
  let history: SessionHistoryResponse = { data: [], nextCursor: null, lastStableEventId: null };
  renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, undefined, undefined, {
    ...historyOptions,
    onCompletedTurn: (turn, eventId) => { history = appendHistoryTurn(history, turn, eventId); },
    onNotice: notice => { history = appendHistoryNotice(history, notice)!; },
  }));
  const onEvent = api.subscribeTimelineEvents.mock.calls[0][1];
  const placement: TimelineEvent = {
    eventId: "ev_10", eventSeq: 10, persistedAt: 10,
    event: {
      type: "systemNotice",
      data: {
        identity: { sessionId: "sess-1", turnId: "unadmitted" },
        occurredAt: 10,
        notice: {
          level: "error",
          content: {
            type: "gitPlacement",
            data: {
              operationId: "failed-placement",
              action: "branch",
              status: { kind: "failed", error: { code: "conflict", message: "Placement failed", localization: null } },
            },
          },
        },
      },
    },
  };
  act(() => { onEvent(placement); onEvent(turnCompleted(11)); });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(history.data[0].precedingNotices).toEqual([placement]);
  expect(history.data[0].notices).toEqual([]);
  expect(api.getSessionHistory).not.toHaveBeenCalled();
});

it("updates cancellation metadata for the current Turn without discarding queued content", async () => {
  restoreActiveTurn("sess-1", runningTurn());
  const onCompletedTurn = vi.fn<(turn: SessionHistoryResponse["data"][number], eventId: string) => void>();
  renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, undefined, undefined,
    { ...historyOptions, onCompletedTurn }));
  const [, onEvent, , , options] = api.subscribeTimelineEvents.mock.calls[0];
  const notify = (cancellationRequested: boolean) => options?.onActiveTurnChanged?.({
    sessionId: "sess-1",
    state: { activeTurn: runningTurn({ cancellationRequested }), latestEventId: "ev_10" },
  });

  act(() => {
    onEvent(textDelta("answer", " tail", 10));
    notify(true);
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(useAppStore.getState().streams["sess-1"].connectionState).toBe("cancelling");
  act(() => notify(false));
  expect(useAppStore.getState().streams["sess-1"].connectionState).toBe("detached");
  act(() => onEvent(turnCompleted(11)));
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  const [turn, eventId] = onCompletedTurn.mock.calls[0];
  expect(eventId).toBe("ev_11");
  expect(turn.result.result.messages[0]?.blocks[0]?.content).toMatchObject({
    type: "assistantText", data: { text: "base tail" },
  });
});

it.each([
  new TalosApiError({ code: AppProtocol.ErrorCode.EventCursorExpired, message: "Expired", localization: null }),
  new TalosStreamTerminatedError({ reason: "lagged", message: "Lagged" }),
])("discards stale notices and pending provenance during recovery: %s", async error => {
  restoreActiveTurn("sess-1", runningTurn());
  const notice = { level: "warning" as const, content: { type: "error" as const,
    data: { code: "internalError" as const, message: "Stale notice", localization: null } } };
  const stale: TimelineEvent = { eventId: "ev_10", eventSeq: 10, persistedAt: 10,
    event: { type: "systemNotice", data: { identity: { sessionId: "sess-1", turnId: "old" }, occurredAt: 10, notice } } };
  useAppStore.getState().upsertNotice("sess-1", stale.eventId, notice);
  useAppStore.getState().setStreamMeta("sess-1", {
    pendingPlacementNotices: [stale],
    pendingAutomationInputs: { "turn-2": { messageId: "msg-next", origin: { type: "goal", goalId: "old-goal", objectiveRevision: 1 } } },
  });
  const settled = sessionHistory([]);
  settled.data[0].completedEventSeq = 10;
  settled.lastStableEventId = "ev_10";
  api.getActiveTurn.mockResolvedValueOnce({ activeTurn: null, lastCompletedEventSeq: 10, latestEventId: "ev_10" });
  api.getSessionHistory.mockResolvedValueOnce(settled);
  api.subscribeTimelineEvents.mockRejectedValueOnce(error);
  const completed: SessionHistoryResponse["data"] = [];
  renderHook(() => useSessionTimelineEvents("sess-1", undefined, true, undefined, undefined,
    { ...historyOptions, onCompletedTurn: turn => completed.push(turn) }));
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(api.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
  expect(useAppStore.getState().streams["sess-1"].blocks).toEqual([]);
  const onEvent = api.subscribeTimelineEvents.mock.calls[1][1];
  act(() => {
    onEvent(withMessage(userInputStarted("next", "Next question", 12), "msg-next", "turn-2"));
    onEvent({ ...turnCompleted(13), event: { type: "agent", data: { ...turnCompleted(13).event.data, identity: { sessionId: "sess-1", turnId: "turn-2" } } } });
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  expect(completed[0]).toMatchObject({ precedingNotices: [], automationInput: null });
});

it("recovers completed automation provenance after replay wins an ordinary reconnect race", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });
  const key = chatKeys.sessionHistory(connectionScope(useAppStore.getState().connection), "sess-1");
  const seed = sessionHistory([]);
  const turn = seed.data[0];
  client.setQueryData<SessionHistoryResponse>(key, { ...seed, nextCursor: "retained-older", lastStableEventId: "ev_10",
    data: [5, 10].map(seq => ({ ...turn, identity: { sessionId: "sess-1", turnId: `turn-${seq}` }, completedEventSeq: seq })) });
  let finishActive!: (value: Awaited<ReturnType<typeof api.getActiveTurn>>) => void;
  api.getActiveTurn.mockImplementationOnce(() => new Promise(resolve => { finishActive = resolve; }));
  api.subscribeTimelineEvents.mockRejectedValueOnce(new Error("brief disconnect"));
  const wrapper = createQueryWrapper(client);
  renderHook(() => {
    const history = useSessionHistoryQuery("sess-1");
    return useSessionTimelineEvents("sess-1", history.data?.lastStableEventId ?? undefined, true, undefined, undefined, {
      history: history.data,
      stableEventSeq: history.data?.data.at(-1)?.completedEventSeq ?? 0,
      reloadHistory: async () => (await history.refetch()).data!,
      onCompletedTurn: (completed, id) => client.setQueryData<SessionHistoryResponse>(key, current => appendHistoryTurn(current, completed, id)),
    });
  }, { wrapper });
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  const [, onEvent, , , options] = api.subscribeTimelineEvents.mock.calls[1];
  act(() => {
    options!.onOpen!();
    onEvent(withMessage(userInputStarted("next", "Automated question", 12), "msg-next", "turn-2"));
    onEvent(withMessage(turnCompleted(13), "msg-next", "turn-2"));
  });
  await act(async () => { await vi.advanceTimersByTimeAsync(32); });
  const replayed = client.getQueryData<SessionHistoryResponse>(key)!;
  expect(replayed.data.at(-1)?.automationInput).toBeNull();
  const automationInput = { messageId: "msg-next", origin: { type: "goal" as const, goalId: "missed-goal", objectiveRevision: 1 } };
  api.getSessionHistory.mockResolvedValueOnce({ ...replayed, nextCursor: "fresh-older",
    data: [{ ...replayed.data.at(-1)!, automationInput }, replayed.data[1]] });
  await act(async () => {
    finishActive({ activeTurn: null, lastCompletedEventSeq: 13, latestEventId: "ev_13" });
    await vi.advanceTimersByTimeAsync(1);
  });
  const reconciled = client.getQueryData<SessionHistoryResponse>(key)!;
  expect(reconciled.data.at(-1)?.automationInput).toEqual(automationInput);
  expect({ terminals: reconciled.data.map(value => value.completedEventSeq), cursor: reconciled.nextCursor })
    .toEqual({ terminals: [5, 10, 13], cursor: "retained-older" });
});

it("does not reload history on an ordinary reconnect without a newer completed Turn", async () => {
  const history = sessionHistory([]);
  history.data[0].completedEventSeq = 10;
  api.getActiveTurn.mockResolvedValue({ activeTurn: null, lastCompletedEventSeq: 10, latestEventId: "ev_10" });
  api.subscribeTimelineEvents.mockRejectedValueOnce(new Error("brief disconnect"));
  renderHook(() => useSessionTimelineEvents("sess-1", "ev_10", true, undefined, undefined,
    { ...historyOptions, history, stableEventSeq: 10 }));
  await act(async () => { await vi.advanceTimersByTimeAsync(2000); });
  await act(async () => { api.subscribeTimelineEvents.mock.calls[1][4]!.onOpen!(); await Promise.resolve(); });
  expect(api.getSessionHistory).not.toHaveBeenCalled();
});
