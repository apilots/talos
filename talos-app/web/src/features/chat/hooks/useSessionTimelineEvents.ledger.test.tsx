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
import { bumpSessionGeneration, resetSessionGenerationRegistry } from "./sessionStreamingLedger";
import { clearInactiveTurnSnapshot, restoreActiveTurn } from "../stream-events";
import { sessionHistory, turnCompleted, userInputStarted } from "../__tests__/streaming-fixtures";
import { runningTurn } from "../__tests__/running-turn-fixture";
import { useAppStore } from "@/shared/store/app-store";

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

  it("ignores events from an old subscription after a session generation change even with higher eventSeq", () => {
    const onLiveTurnCompleted = vi.fn();
    renderHook(() =>
      useSessionTimelineEvents("sess-1", "event-4", true, undefined, undefined, {
        ...historyOptions,
        onLiveTurnCompleted,
      }),
    );
    const onEvent = apiMocks.subscribeTimelineEvents.mock.calls[0]?.[1] as (event: TimelineEvent) => void;
    expect(onEvent).toBeDefined();

    act(() => {
      bumpSessionGeneration("sess-1");
      useAppStore.getState().resetStream("sess-1");
    });

    act(() => {
      onEvent(userInputStarted("old-input", "from old gen", 500));
      onEvent(turnCompleted(501));
    });

    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual([]);
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBeUndefined();
    expect(onLiveTurnCompleted).not.toHaveBeenCalled();
  });

  it("keeps resync/lagged recovery silent while triggering onLiveTurnCompleted only on live completion", async () => {
    const onLiveTurnCompleted = vi.fn();
    apiMocks.subscribeTimelineEvents
      .mockRejectedValueOnce(new TalosStreamTerminatedError({ reason: "lagged", message: "lagged" }))
      .mockImplementationOnce(() => new Promise(() => undefined));
    const recoveredHistory = sessionHistory([]);
    recoveredHistory.data[0].completedEventSeq = 11;
    recoveredHistory.lastStableEventId = "ev_11";
    apiMocks.getActiveTurn.mockResolvedValue({
      activeTurn: null,
      lastCompletedEventSeq: 11,
      latestEventId: "ev_11",
    });
    apiMocks.getSessionHistory.mockResolvedValue(recoveredHistory);

    renderHook(() =>
      useSessionTimelineEvents("sess-1", "event-4", true, undefined, undefined, {
        ...historyOptions,
        onLiveTurnCompleted,
      }),
    );
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(onLiveTurnCompleted).not.toHaveBeenCalled();

    const onEvent = apiMocks.subscribeTimelineEvents.mock.calls[1]?.[1] as (event: TimelineEvent) => void;
    act(() => onEvent(turnCompleted(12)));
    expect(onLiveTurnCompleted).toHaveBeenCalledTimes(1);
    expect(onLiveTurnCompleted).toHaveBeenCalledWith(
      expect.objectContaining({ kind: "turn_completed", sessionId: "sess-1", eventSeq: 12 }),
    );
  });

  it("does not wipe live streaming blocks on empty or stale Active Turn reads", () => {
    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }));
    const blocksBefore = useAppStore.getState().streams["sess-1"]?.blocks;
    expect(blocksBefore?.length).toBeGreaterThan(0);

    clearInactiveTurnSnapshot("sess-1");
    expect(useAppStore.getState().streams["sess-1"]?.isStreaming).toBe(true);
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(blocksBefore);

    restoreActiveTurn("sess-1", runningTurn({ lastEventSeq: 9, lastEventId: "ev_9" }));
    expect(useAppStore.getState().streams["sess-1"]?.lastEventSeq).toBe(15);
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(blocksBefore);
  });
});
