// @vitest-environment jsdom

import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TalosStreamTerminatedError, type TimelineEvent } from "@talos/sdk-browser";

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
  turnCompleted,
  userInputStarted,
} from "../__tests__/streaming-fixtures";
import { runningTurn } from "../__tests__/running-turn-fixture";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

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

  it("drops old-generation callbacks and renders low-seq events after a remote clear", () => {
    const onLiveTurnCompleted = vi.fn();
    renderHook(() =>
      useSessionTimelineEvents("sess-1", "event-50", true, undefined, undefined, {
        ...historyOptions,
        stableEventSeq: 50,
        onLiveTurnCompleted,
      }),
    );
    const firstOnEvent = apiMocks.subscribeTimelineEvents.mock.calls[0]?.[1] as (event: TimelineEvent) => void;
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(1);

    // Remote clear advances generation on incoming event -> low-seq (seq 1) must render despite old stableEventSeq 50!
    const nextGenEvent = Object.assign({}, userInputStarted("fresh-1", "after remote clear", 1), {
      historyGeneration: 2,
    });
    act(() => firstOnEvent(nextGenEvent));
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual([
      expect.objectContaining({ kind: "user", text: "after remote clear" }),
    ]);
    // Generation bump triggers resubscription cleanly
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);

    // Stale event from old generation 0 with higher seq 500 is dropped
    const staleEvent = Object.assign({}, turnCompleted(500), { historyGeneration: 0 });
    act(() => firstOnEvent(staleEvent));
    expect(onLiveTurnCompleted).not.toHaveBeenCalled();

    // Local generation bump also invalidates the current subscription
    const scopeKey = sessionGenerationScopeKey(connectionScope(useAppStore.getState().connection), "sess-1");
    const secondOnEvent = apiMocks.subscribeTimelineEvents.mock.calls[1]?.[1] as (event: TimelineEvent) => void;
    act(() => {
      const nextGen = bumpSessionGeneration(scopeKey);
      useAppStore.getState().resetStream("sess-1", { clearIdentities: true, historyGeneration: nextGen });
    });
    act(() => secondOnEvent(turnCompleted(600)));
    expect(onLiveTurnCompleted).not.toHaveBeenCalled();
  });

  it("keeps replayed terminals on reconnect silent while firing onLiveTurnCompleted on genuine live completions", async () => {
    vi.useFakeTimers();
    const onLiveTurnCompleted = vi.fn();
    let rejectFirst!: (error: Error) => void;
    apiMocks.subscribeTimelineEvents
      .mockImplementationOnce(() => new Promise((_res, rej) => { rejectFirst = rej; }))
      .mockImplementationOnce(() => new Promise(() => undefined));
    apiMocks.getActiveTurn.mockResolvedValue({
      activeTurn: null,
      lastCompletedEventSeq: 11,
      latestEventId: "ev_11",
    });
    apiMocks.getSessionHistory.mockResolvedValue(sessionHistory([]));

    renderHook(() =>
      useSessionTimelineEvents("sess-1", "event-4", true, undefined, undefined, {
        ...historyOptions,
        onLiveTurnCompleted,
      }),
    );

    // Disconnect and reconnect (attempt 1)
    await act(async () => { rejectFirst(new Error("network drop")); await Promise.resolve(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(apiMocks.subscribeTimelineEvents).toHaveBeenCalledTimes(2);

    const onEvent = apiMocks.subscribeTimelineEvents.mock.calls[1]?.[1] as (event: TimelineEvent) => void;
    const options = apiMocks.subscribeTimelineEvents.mock.calls[1]?.[4];

    // Replayed terminal arriving on reconnect before onOpen settles MUST stay silent
    act(() => onEvent(turnCompleted(10)));
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(onLiveTurnCompleted).not.toHaveBeenCalled();

    // onOpen settles catch-up ceiling at seq 11
    await act(async () => { options?.onOpen?.(); await Promise.resolve(); await Promise.resolve(); });

    // Replayed terminal at seq 11 (<= ceiling) stays silent
    act(() => onEvent(turnCompleted(11)));
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(onLiveTurnCompleted).not.toHaveBeenCalled();

    // Genuine live terminal at seq 12 (> ceiling) fires onLiveTurnCompleted
    act(() => onEvent(turnCompleted(12)));
    await act(async () => { await vi.advanceTimersByTimeAsync(32); });
    expect(onLiveTurnCompleted).toHaveBeenCalledTimes(1);
    expect(onLiveTurnCompleted).toHaveBeenCalledWith(
      expect.objectContaining({ kind: "turn_completed", sessionId: "sess-1", eventSeq: 12 }),
    );
  });

  it("preserves local live streaming blocks when lagged recovery returns stale or empty snapshots", async () => {
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    const blocksBefore = useAppStore.getState().streams["sess-1"]?.blocks;
    expect(blocksBefore?.length).toBeGreaterThan(0);

    const staleHistory = sessionHistory([]);
    staleHistory.data[0].identity.turnId = "turn-0";
    staleHistory.data[0].completedEventSeq = 4;
    staleHistory.lastStableEventId = "ev_4";

    // Lagged recovery #1 returns stale activeTurn (seq 9 < local 15); #2 returns empty activeTurn: null
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged-1" }))
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged-2" }))
      .mockImplementationOnce(() => new Promise(() => undefined));
    apiMocks.getActiveTurn
      .mockResolvedValueOnce({ activeTurn: runningTurn({ lastEventSeq: 9, lastEventId: "ev_9" }), lastCompletedEventSeq: 4, latestEventId: "ev_9" })
      .mockResolvedValueOnce({ activeTurn: null, lastCompletedEventSeq: 4, latestEventId: "ev_4" });
    apiMocks.getSessionHistory.mockResolvedValue(staleHistory);

    renderHook(() => useSessionTimelineEvents("sess-1", "ev_15", true, undefined, undefined, historyOptions));
    await act(async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); });

    expect(useAppStore.getState().streams["sess-1"]?.isStreaming).toBe(true);
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBe(15);
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(blocksBefore);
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
});
