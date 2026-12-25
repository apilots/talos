import { describe, expect, it } from "vitest";
import type { SessionActiveTurnResponse, SessionHistoryResponse } from "@talos/sdk-core";

import {
  advanceGeneration,
  createSessionStreamingLedger,
  patchHistoryMetadata,
  reconcileActiveTurnSnapshot,
  reconcileHistorySnapshot,
  reconcileTimelineEvent,
} from "./sessionStreamingLedger";
import {
  historyTextItem,
  sessionHistory,
  textDelta,
  turnCompleted,
  userInputStarted,
  withMessage,
} from "../__tests__/streaming-fixtures";
import { runningTurn } from "../__tests__/running-turn-fixture";

function historyTurnPage(
  turnId: string,
  completedEventSeq: number,
  nextCursor: string | null = null,
): SessionHistoryResponse {
  const base = sessionHistory([
    historyTextItem(`input-${turnId}`, "user_input", "input", `prompt for ${turnId}`),
    historyTextItem(`ans-${turnId}`, "assistant_text", "final_answer", `answer for ${turnId}`),
  ]);
  base.data[0].identity.turnId = turnId;
  base.data[0].completedEventSeq = completedEventSeq;
  return { data: base.data, nextCursor, lastStableEventId: `ev_${completedEventSeq}` };
}

describe("sessionStreamingLedger — protocol-anchored reconciliation", () => {
  it("rejects stale historyGeneration snapshots and events even when eventSeq is higher", () => {
    let state = reconcileHistorySnapshot(createSessionStreamingLedger("scope-1", 0), {
      response: historyTurnPage("turn-old", 100),
      historyGeneration: 0,
    }).state;

    const advanced = advanceGeneration(state);
    expect(advanced.changed).toBe(true);
    state = advanced.state;
    expect(state.historyGeneration).toBe(1);
    expect(state.history?.data).toEqual([]);

    const staleHistory = reconcileHistorySnapshot(state, {
      response: historyTurnPage("turn-stale", 500),
      historyGeneration: 0,
    });
    expect(staleHistory.applied).toBe(false);
    expect(staleHistory.reason).toBe("stale_generation");

    const staleActive = reconcileActiveTurnSnapshot(state, {
      response: { activeTurn: runningTurn({ lastEventSeq: 500, lastEventId: "ev_500" }), lastCompletedEventSeq: 0, latestEventId: "ev_500" },
      historyGeneration: 0,
    });
    expect(staleActive.applied).toBe(false);
    expect(staleActive.reason).toBe("stale_generation");

    const staleEvent = reconcileTimelineEvent(state, { event: turnCompleted(999), historyGeneration: 0, source: "live" });
    expect(staleEvent.accepted).toBe(false);
    expect(staleEvent.reason).toBe("stale_generation");
    expect(staleEvent.completionEffect).toBeUndefined();
  });

  it("keeps paginated or non-subsuming History snapshots merge-only without dropping live turns", () => {
    let state = createSessionStreamingLedger("scope-1", 1);
    state = reconcileTimelineEvent(state, {
      event: withMessage(userInputStarted("input-2", "second", 25), "msg-2", "turn-2"),
      historyGeneration: 1,
      source: "live",
    }).state;
    state = reconcileTimelineEvent(state, {
      event: withMessage(textDelta("ans-2", "streaming...", 26), "msg-ans-2", "turn-2"),
      historyGeneration: 1,
      source: "live",
    }).state;

    const merged = reconcileHistorySnapshot(state, {
      response: historyTurnPage("turn-1", 10, "cursor-0"),
      historyGeneration: 1,
      coveredThroughEventSeq: 10,
      paginated: true,
    });
    expect(merged.applied).toBe(true);
    expect(merged.state.history?.data.map((t) => t.identity.turnId)).toEqual(["turn-1"]);
    expect(merged.state.activeTurn?.turnId).toBe("turn-2");
    expect(merged.state.activeTurn?.isStreaming).toBe(true);
    expect(merged.state.lastEventSeq).toBe(26);

    const emptyStale = reconcileHistorySnapshot(merged.state, {
      response: { data: [], nextCursor: null, lastStableEventId: null },
      historyGeneration: 1,
      coveredThroughEventSeq: 5,
      paginated: true,
    });
    expect(emptyStale.state.history?.data.map((t) => t.identity.turnId)).toEqual(["turn-1"]);
    expect(emptyStale.state.activeTurn?.turnId).toBe("turn-2");
  });

  it("removes turns only via explicit reset or deletion tombstones and preserves messages on metadata patches", () => {
    let state = reconcileHistorySnapshot(createSessionStreamingLedger("scope-1", 1), {
      response: historyTurnPage("turn-1", 10),
      historyGeneration: 1,
    }).state;
    state = reconcileHistorySnapshot(state, {
      response: historyTurnPage("turn-2", 20),
      historyGeneration: 1,
    }).state;

    const originalMessages = state.history!.data[0].result.result.messages;
    const patched = patchHistoryMetadata(state, {
      turnId: "turn-1",
      historyGeneration: 1,
      automationInput: { messageId: "msg-input-turn-1", origin: { type: "goal", goalId: "g-1", objectiveRevision: 1 } },
    });
    expect(patched.applied).toBe(true);
    expect(patched.state.history!.data[0].result.result.messages).toBe(originalMessages);

    const tombstoned = reconcileHistorySnapshot(patched.state, {
      response: historyTurnPage("turn-2", 20),
      historyGeneration: 1,
      deletedTurnIds: ["turn-1"],
    });
    expect(tombstoned.state.history?.data.map((t) => t.identity.turnId)).toEqual(["turn-2"]);

    const reset = reconcileHistorySnapshot(tombstoned.state, {
      response: { data: [], nextCursor: null, lastStableEventId: null },
      historyGeneration: 1,
      reset: true,
    });
    expect(reset.state.history?.data).toEqual([]);
  });

  it("protects live streaming blocks from stale or empty Active Turn reads", () => {
    let state = createSessionStreamingLedger("scope-1", 1);
    state = reconcileTimelineEvent(state, { event: userInputStarted("input-1", "hello", 10), historyGeneration: 1, source: "live" }).state;
    state = reconcileTimelineEvent(state, { event: textDelta("ans-1", "live chunk", 12), historyGeneration: 1, source: "live" }).state;

    const emptyRead: SessionActiveTurnResponse = { activeTurn: null, lastCompletedEventSeq: 0, latestEventId: null };
    const emptyResult = reconcileActiveTurnSnapshot(state, { response: emptyRead, historyGeneration: 1 });
    expect(emptyResult.applied).toBe(false);
    expect(emptyResult.reason).toBe("empty_active_turn_during_streaming");
    expect(emptyResult.state.activeTurn?.isStreaming).toBe(true);

    const staleRead = reconcileActiveTurnSnapshot(state, {
      response: { activeTurn: runningTurn({ lastEventSeq: 9, lastEventId: "ev_9" }), lastCompletedEventSeq: 0, latestEventId: "ev_9" },
      historyGeneration: 1,
    });
    expect(staleRead.applied).toBe(false);
    expect(staleRead.reason).toBe("stale_event_seq");
    expect(staleRead.state.lastEventSeq).toBe(12);

    const uncovered = reconcileActiveTurnSnapshot(state, {
      response: { activeTurn: runningTurn({ lastEventSeq: 15, lastEventId: "ev_15" }), lastCompletedEventSeq: 8, latestEventId: "ev_15" },
      historyGeneration: 1,
    });
    expect(uncovered.applied).toBe(false);
    expect(uncovered.action).toBe("needs_history_reload");
  });

  it("separates silent replay/resync from live turn completion side effects", () => {
    let state = createSessionStreamingLedger("scope-1", 1);
    const replay = reconcileTimelineEvent(state, { event: turnCompleted(10), historyGeneration: 1, source: "replay" });
    expect(replay.accepted).toBe(true);
    expect(replay.completionEffect).toBeUndefined();
    state = replay.state;

    const baseCompleted = turnCompleted(15);
    const failedEvent = {
      ...baseCompleted,
      event: {
        type: "agent" as const,
        data: {
          ...baseCompleted.event.data,
          payload: {
            type: "turnFailed" as const,
            data: { error: { code: "internalError" as const, message: "boom", localization: null }, retryable: false },
          },
        },
      },
    };
    const resync = reconcileTimelineEvent(state, { event: failedEvent, historyGeneration: 1, source: "resync" });
    expect(resync.accepted).toBe(true);
    expect(resync.completionEffect).toBeUndefined();
    state = resync.state;

    const live = reconcileTimelineEvent(state, { event: turnCompleted(20), historyGeneration: 1, source: "live" });
    expect(live.accepted).toBe(true);
    expect(live.completionEffect).toEqual({
      kind: "turn_completed",
      sessionId: "sess-1",
      turnId: "turn-1",
      eventSeq: 20,
      eventId: "ev_20",
      historyGeneration: 1,
    });
  });
});
