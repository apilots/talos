// @vitest-environment jsdom

import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppProtocol, TalosApiError, TalosStreamTerminatedError, type TimelineEvent } from "@talos/sdk-browser";

import {
  cleanupTimelineEventsTest,
  getTimelineEventsMocks,
  historyOptions,
  resetTimelineEventsTest,
} from "./useSessionTimelineEvents.test-support";
import { useSessionTimelineEvents } from "./useSessionTimelineEvents";
import {
  bumpSessionGeneration,
  resetSessionGenerationRegistry,
  sessionGenerationScopeKey,
} from "./rowIdentityLedger";
import { clearInactiveTurnSnapshot, restoreActiveTurn } from "../stream-events";
import {
  pendingUserAction,
  sessionHistory,
  textDelta,
  turnCompleted,
  userInputStarted,
} from "../__tests__/streaming-fixtures";
import { runningTurn } from "../__tests__/running-turn-fixture";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { sessionRouteComputer } from "@/shared/api/session-route";

const apiMocks = getTimelineEventsMocks();

describe("useSessionTimelineEvents — ledger invariants", () => {
  beforeEach(() => {
    resetSessionGenerationRegistry();
    resetTimelineEventsTest();
  });
  afterEach(() => {
    cleanupTimelineEventsTest();
    resetSessionGenerationRegistry();
  });

  it("drops old-generation callbacks on clear and renders both first and second batches (seq 1 & 2) after resubscribe", async () => {
    vi.useFakeTimers();
    apiMocks.subscribeTimelineEvents.mockImplementation(() => new Promise(() => undefined));
    const { rerender } = renderHook(
      ({ stableEventSeq, afterEventId }: { stableEventSeq: number; afterEventId?: string }) =>
        useSessionTimelineEvents("sess-1", afterEventId, true, undefined, undefined, {
          ...historyOptions,
          stableEventSeq,
        }),
      { initialProps: { stableEventSeq: 50, afterEventId: "ev_50" as string | undefined } },
    );
    const oldOnEvent = apiMocks.subscribeTimelineEvents.mock.calls[0]?.[1] as (event: TimelineEvent) => void;
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(1);

    // Clear uses the same route-computer scope key as History/send/clear
    const scopeKey = sessionGenerationScopeKey(
      connectionScope(useAppStore.getState().connection),
      "sess-1",
      sessionRouteComputer("sess-1"),
    );
    act(() => {
      const nextGen = bumpSessionGeneration(scopeKey);
      useAppStore.getState().resetStream("sess-1", { clearIdentities: true, historyGeneration: nextGen });
    });
    rerender({ stableEventSeq: 0, afterEventId: undefined });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
    expect(apiMocks.subscribeTimelineEvents.mock.calls[1]?.[3]).toBeUndefined();

    // Old subscription delivering high-seq event is ignored
    act(() => oldOnEvent(turnCompleted(500)));
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBeUndefined();

    // New subscription renders BOTH batch 1 (seq 1) and batch 2 (seq 2)
    const newOnEvent = apiMocks.subscribeTimelineEvents.mock.calls[1]?.[1] as (event: TimelineEvent) => void;
    act(() => newOnEvent(userInputStarted("fresh-1", "first after clear", 1)));
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBe(1);
    act(() => newOnEvent(textDelta("ans-1", "second batch", 2)));
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBe(2);
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(
      expect.arrayContaining([expect.objectContaining({ kind: "user", text: "first after clear" })]),
    );
  });

  it("preserves local live streaming blocks on stale AND all-empty lagged recovery reads", async () => {
    vi.useFakeTimers();
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    const blocksBefore = useAppStore.getState().streams["sess-1"]?.blocks;
    expect(blocksBefore?.length).toBeGreaterThan(0);

    const staleHistory = sessionHistory([]);
    staleHistory.data[0].identity.turnId = "turn-0";
    staleHistory.data[0].completedEventSeq = 4;
    staleHistory.lastStableEventId = "ev_4";

    // Lagged #1: stale activeTurn (seq 9) + stale history (seq 4); Lagged #2: all-empty recovery read
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged-1" }))
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged-2" }))
      .mockImplementationOnce(() => new Promise(() => undefined));
    apiMocks.getActiveTurn
      .mockResolvedValueOnce({ activeTurn: runningTurn({ lastEventSeq: 9, lastEventId: "ev_9" }), lastCompletedEventSeq: 4, latestEventId: "ev_9" })
      .mockResolvedValueOnce({ activeTurn: null, lastCompletedEventSeq: 0, latestEventId: null });
    apiMocks.getSessionHistory
      .mockResolvedValueOnce(staleHistory)
      .mockResolvedValueOnce({ data: [], nextCursor: null, lastStableEventId: null });

    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, historyOptions));
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    // Stale recovery does not tight-loop; waits for backoff
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    // All-empty recovery while streaming at seq=15 STILL preserves live blocks!
    expect(useAppStore.getState().streams["sess-1"]?.isStreaming).toBe(true);
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBe(15);
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(blocksBefore);
  });

  it("never reuses a rejected expired cursor on EventCursorExpired and falls back to empty cursor without tight-looping", async () => {
    vi.useFakeTimers();
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    const expiredError = new TalosApiError({
      code: AppProtocol.ErrorCode.EventCursorExpired,
      message: "Cursor expired",
      localization: null,
    });
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(expiredError)
      .mockRejectedValueOnce(expiredError)
      .mockImplementationOnce(() => new Promise(() => undefined));
    apiMocks.getActiveTurn.mockResolvedValue({
      activeTurn: null,
      lastCompletedEventSeq: 0,
      latestEventId: "ev_20",
    });
    apiMocks.getSessionHistory.mockResolvedValue({ data: [], nextCursor: null, lastStableEventId: null });

    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, historyOptions));
    await act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); });

    // Attempt 1 sent rejected "ev_15"; attempt 2 MUST resume from undefined (not "ev_15")!
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
    expect(apiMocks.subscribeTimelineEvents.mock.calls[0]?.[3]).toBe("ev_15");
    expect(apiMocks.subscribeTimelineEvents.mock.calls[1]?.[3]).toBeUndefined();

    // If attempt 2 also fails with no further cursor progress, it backs off instead of tight-looping
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(3);
  });

  it("distinguishes transient idle_snapshot from confirmed resource_not_found cleanup during streaming", () => {
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    useAppStore.getState().setPendingUserAction("sess-1", pendingUserAction({ actionId: "act-1" }));

    clearInactiveTurnSnapshot("sess-1", "idle_snapshot");
    expect(useAppStore.getState().streams["sess-1"]?.isStreaming).toBe(true);
    expect(useAppStore.getState().streams["sess-1"]?.pendingUserAction?.actionId).toBe("act-1");

    clearInactiveTurnSnapshot("sess-1", "resource_not_found");
    expect(useAppStore.getState().streams["sess-1"]?.isStreaming).toBe(false);
    expect(useAppStore.getState().streams["sess-1"]?.pendingUserAction).toBeUndefined();
  });

  it("uses the remote generation to clear live state and resumes the new history boundary", async () => {
    vi.useFakeTimers();
    const state = useAppStore.getState();
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    state.setStreamMeta("sess-1", { serverHistoryGeneration: 0 });
    state.setPendingUserAction("sess-1", pendingUserAction({ actionId: "old-approval" }));
    const freshHistory = sessionHistory([]);
    freshHistory.historyGeneration = 1;
    freshHistory.data[0].identity.turnId = "new-turn";
    freshHistory.data[0].completedEventSeq = 30;
    freshHistory.lastStableEventId = "ev_30";
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosApiError({ code: AppProtocol.ErrorCode.EventCursorExpired, message: "expired", localization: null }))
      .mockImplementation(() => new Promise(() => undefined));
    apiMocks.getActiveTurn.mockResolvedValue({ activeTurn: null, historyGeneration: 1, lastCompletedEventSeq: 30, latestEventId: "ev_30" });
    apiMocks.getSessionHistory.mockResolvedValue(freshHistory);
    const onHistoryReset = vi.fn();
    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, {
      ...historyOptions, onHistoryReset, history: { ...historyOptions.history, historyGeneration: 0 },
    }));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
      isStreaming: false, lastEventId: "ev_30", serverHistoryGeneration: 1, blocks: [],
    });
    expect(useAppStore.getState().streams["sess-1"]?.pendingUserAction).toBeUndefined();
    expect(onHistoryReset).toHaveBeenCalledOnce();
    expect(apiMocks.subscribeTimelineEvents.mock.calls.at(-1)?.[3]).toBe("ev_30");
  });

  it("does not settle an ACK without a Turn ID using the previous terminal", async () => {
    vi.useFakeTimers();
    useAppStore.getState().setStreamMeta("sess-1", {
      isStreaming: true, connectionState: "awaiting", activeMessageId: "new-message",
      lastEventSeq: 15, lastEventId: "ev_15",
    });
    const history = sessionHistory([]);
    history.data[0].completedEventSeq = 15;
    history.lastStableEventId = "ev_15";
    apiMocks.getSessionHistory.mockResolvedValue(history);
    apiMocks.getActiveTurn.mockResolvedValue({ activeTurn: null, lastCompletedEventSeq: 15, latestEventId: "ev_15" });
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged" }))
      .mockImplementation(() => new Promise(() => undefined));
    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, historyOptions));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({ isStreaming: true, activeMessageId: "new-message" });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
  });


  it("excludes the rejected cursor even when the active snapshot repeats it", async () => {
    vi.useFakeTimers();
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosApiError({ code: AppProtocol.ErrorCode.EventCursorExpired, message: "expired", localization: null }))
      .mockImplementation(() => new Promise(() => undefined));
    apiMocks.getActiveTurn.mockResolvedValue({ activeTurn: runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }), lastCompletedEventSeq: 0, latestEventId: "ev_15" });
    apiMocks.getSessionHistory.mockResolvedValue({ data: [], nextCursor: null, lastStableEventId: null });
    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, historyOptions));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(apiMocks.subscribeTimelineEvents.mock.calls[1]?.[3]).toBeUndefined();
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
  });

  it("backs off on repeated idle lagged snapshots at the same cursor", async () => {
    vi.useFakeTimers();
    const history = sessionHistory([]);
    history.data[0].completedEventSeq = 15;
    history.lastStableEventId = "ev_15";
    apiMocks.getSessionHistory.mockResolvedValue(history);
    apiMocks.getActiveTurn.mockResolvedValue({ activeTurn: null, lastCompletedEventSeq: 15, latestEventId: "ev_15" });
    apiMocks.subscribeTimelineEvents.mockRejectedValue(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged" }));
    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, {
      ...historyOptions, history, stableEventSeq: 15,
    }));
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);
  });

});
