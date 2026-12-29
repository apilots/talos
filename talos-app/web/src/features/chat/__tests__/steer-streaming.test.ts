import { beforeEach, describe, expect, it } from "vitest";

import { applyStreamEvent, buildBlocksFromHistorySnapshot, clearInactiveTurnSnapshot, restoreActiveTurn } from "../stream-events";
import { buildSessionBlocks } from "../hooks/useSessionBlocks";
import { bindSubmissionAck } from "../hooks/rowIdentityLedger";
import { useAppStore } from "@/shared/store/app-store";
import { activeTurn, baseEvent, sessionHistory, turnCompleted, itemCompleted, itemStarted, textDelta, userInputStarted, withMessage } from "./streaming-fixtures";

describe("same-turn user input streaming", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1");
  });

  it("restores independent steers, ignores stale snapshots and delivers only the surviving ID", () => {
    const steer = (id: string) => {
      const { payload } = userInputStarted(id, "Same text", 1).event.data;
      if (payload.type !== "messageStarted") throw new Error("Invalid fixture");
      return payload.data.message;
    };
    const a = steer("a");
    const b = steer("b");
    const { ledger } = bindSubmissionAck(undefined, { clientMessageId: "local-b", messageId: b.messageId });
    useAppStore.getState().setStreamMeta("sess-1", { rowIdentities: ledger });
    const snapshot = activeTurn({ pendingSteering: [a], lastSequence: 1, lastEventSeq: 1, lastEventId: "ev_1" });
    restoreActiveTurn("sess-1", snapshot);
    expect(useAppStore.getState().streams["sess-1"].rowIdentities?.byMessageId[a.messageId]).toBeDefined();
    const rows = () => buildSessionBlocks({
      sessionId: "sess-1", streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(undefined), waitingResponseDetail: "", waitingResponseTitle: "",
      stoppingResponseDetail: "", stoppingResponseTitle: "",
    }).filter(row => row.kind === "user");
    applyStreamEvent("sess-1", baseEvent({ type: "steeringSubmitted", data: b }, 2));
    expect(rows().map(row => row.steering?.status)).toEqual(["pending", "pending"]);
    expect(rows()[1].rowKey).toBe("local-b");
    useAppStore.getState().setStreamError("sess-1", { code: "timeout", localization: null, message: "Stop timed out" });
    expect(rows().map(row => row.steering?.status)).toEqual(["pending", "pending"]);
    applyStreamEvent("sess-1", {
      eventId: "ev_3", eventSeq: 3, persistedAt: 3,
      event: { type: "systemNotice", data: { identity: snapshot.identity, occurredAt: 3,
        notice: { level: "info", content: { type: "steeringWithdrawn", data: a.messageId } } } },
    });
    restoreActiveTurn("sess-1", snapshot);
    expect(rows().map(row => row.messageId)).toEqual([b.messageId]);
    applyStreamEvent("sess-1", baseEvent({ type: "messageCompleted", data: b }, 4));
    expect(rows().map(row => [row.rowKey, row.steering])).toEqual([["local-b", undefined]]);
    applyStreamEvent("sess-1", baseEvent({ type: "steeringSubmitted", data: steer("c") }, 5));
    const turn = applyStreamEvent("sess-1", turnCompleted(6));
    expect(rows().at(-1)?.steering?.status).toBe("undelivered");
    if (!turn) throw new Error("Missing completed Turn");
    expect(turn.result.result.messages.map(m => m.messageId)).toEqual([b.messageId]);
    const history = buildBlocksFromHistorySnapshot({ ...sessionHistory([]), data: [turn] });
    expect(history.blocks.at(-1)).toMatchObject({ kind: "user", messageId: "msg-c", steering: { status: "undelivered" } });
    expect(history.blocks.some(block => block.kind === "notice")).toBe(false);
    clearInactiveTurnSnapshot("sess-1");
    expect(useAppStore.getState().streams["sess-1"].pendingSteering).toBeUndefined();
    expect(rows().some(row => row.steering)).toBe(false);
  });

  it("drops old pending steers when a new Turn starts with a user completion", () => {
    const { payload } = userInputStarted("old", "Old", 1).event.data;
    if (payload.type !== "messageStarted") throw new Error("Invalid fixture");
    const old = payload.data.message;
    applyStreamEvent("sess-1", baseEvent({ type: "steeringSubmitted", data: old }, 1));
    expect(useAppStore.getState().streams["sess-1"].pendingSteering).toEqual([old]);
    const next = baseEvent({ type: "messageCompleted", data: { ...old, turnId: "turn-2", messageId: "next" } }, 2);
    next.event.data.identity.turnId = "turn-2";
    applyStreamEvent("sess-1", next);
    expect(useAppStore.getState().streams["sess-1"].pendingSteering).toBeUndefined();
  });

  it("keeps accepted input visible until its matching canonical message arrives", () => {
    const state = useAppStore.getState();
    state.setPendingInput("sess-1", {
      text: "Current question", fileIds: [], clientMessageId: "client-current",
      serverMessageId: "msg-current", phase: "accepted",
    });
    state.setStreamMeta("sess-1", { lastEventSeq: 10, isStreaming: true });
    applyStreamEvent("sess-1", userInputStarted("old", "Old question", 2));
    const started = userInputStarted("current", "Current question", 11, [], "msg-current");
    if (started.event.data.payload.type !== "messageStarted") throw new Error("Invalid fixture");
    const completedMessage = structuredClone(started.event.data.payload.data.message);
    started.event.data.payload.data.message.blocks = [];
    applyStreamEvent("sess-1", started);
    expect(useAppStore.getState().streams["sess-1"]?.pendingInput).toMatchObject({
      text: "Current question", serverMessageId: "msg-current", phase: "accepted",
    });
    applyStreamEvent("sess-1", {
      ...started, eventSeq: 12, eventId: "ev_12",
      event: { type: "agent", data: { ...started.event.data, sequence: 12, payload: { type: "messageCompleted", data: completedMessage } } },
    });
    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual([
      { id: "user-turn-1-msg-current", kind: "user", turnId: "turn-1", messageId: "msg-current", text: "Current question", fileIds: [], createdAt: 1, live: false },
    ]);
  });

  it("renders server user input without duplicating completed pending input", () => {
    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello from local",
      fileIds: [],
      clientMessageId: "client-1",
      serverMessageId: "msg-input-1",
      phase: "accepted",
    });

    applyStreamEvent("sess-1", userInputStarted("input-1", "hello from server", 1));
    applyStreamEvent("sess-1", withMessage(itemCompleted("input-1", 2, "user_input"), "msg-input-1", "turn-1"));

    const blocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(undefined),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });

    expect(blocks.filter((block) => block.kind === "user")).toEqual([
      expect.objectContaining({ id: "user-turn-1-msg-input-1", text: "hello from server" }) as unknown,
    ]);
    expect(useAppStore.getState().streams["sess-1"]?.pendingInput?.phase).toBe("completed");
  });

  it("uses the backend-acknowledged message id for a pending user block", () => {
    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello from local",
      fileIds: [],
      clientMessageId: "client-1",
      serverMessageId: "msg-1",
      phase: "accepted",
    });

    const blocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(undefined),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });

    expect(blocks).toEqual([
      expect.objectContaining({ id: "user-msg-1", kind: "user", live: true }) as unknown,
    ]);
  });

  it("interleaves user inputs with model work", () => {
    applyStreamEvent("sess-1", userInputStarted("input-1", "initial", 1));
    applyStreamEvent("sess-1", itemStarted("thinking-1", "assistant_text", "commentary", 2));
    applyStreamEvent("sess-1", textDelta("thinking-1", "before steer", 3));
    applyStreamEvent("sess-1", userInputStarted("input-2", "steer", 4, ["file-1"]));
    applyStreamEvent("sess-1", itemStarted("answer-1", "assistant_text", "final_answer", 5));
    applyStreamEvent("sess-1", textDelta("answer-1", "after steer", 6));

    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual([
      expect.objectContaining({ id: "user-turn-1-msg-input-1", text: "initial", fileIds: [] }) as unknown,
      expect.objectContaining({
        id: "timeline-sess-1-turn-1-msg-input-1",
        items: [expect.objectContaining({ text: "before steer" }) as unknown],
      }) as unknown,
      expect.objectContaining({ id: "user-turn-1-msg-input-2", text: "steer", fileIds: ["file-1"] }) as unknown,
      expect.objectContaining({
        id: "timeline-sess-1-turn-1-msg-input-2",
        items: [expect.objectContaining({ text: "after steer" }) as unknown],
      }) as unknown,
    ]);
  });
});
