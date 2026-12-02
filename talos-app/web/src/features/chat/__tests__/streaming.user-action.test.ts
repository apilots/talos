import { beforeEach, describe, expect, it } from "vitest";

import {
  applyActiveTurnSnapshot,
  applyStreamEvent,
  restoreActiveTurn,
} from "../stream-events";
import { useAppStore } from "@/shared/store/app-store";
import {
  activeTurn,
  baseEvent,
  itemStarted,
  pendingUserAction,
  textDelta,
  toolResult,
  turnCompleted,
  userInputStarted,
  waitingForUserAction,
  withMessage,
} from "./streaming-fixtures";
import { runningTurn } from "./running-turn-fixture";

describe("timeline user action events", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1");
  });

  it("keeps the turn live while the canonical event waits for user action", () => {
    applyStreamEvent("sess-1", itemStarted("tool-1", "tool_call", "acting", 1));
    applyStreamEvent("sess-1", waitingForUserAction(2));

    const stream = useAppStore.getState().streams["sess-1"];
    expect(stream).toMatchObject({
      activeTurnId: "turn-1",
      isStreaming: true,
      connectionState: "detached",
      lastEventId: "ev_2",
      pendingUserAction: { actionId: "action-1", itemId: "tool-1" },
    });
    expect(stream?.blocks).toEqual([
      expect.objectContaining({
        kind: "timeline",
        live: true,
        items: expect.arrayContaining([expect.objectContaining({ itemId: "tool-1", status: "waitingForInput" }) as unknown]) as unknown,
      }) as unknown,
    ]);

    applyStreamEvent("sess-1", turnCompleted(3));
    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
      isStreaming: false,
      connectionState: "idle",
      pendingUserAction: undefined,
    });
  });

  it("does not advance the consumed cursor from an active turn index", () => {
    useAppStore.getState().setStreamMeta("sess-1", { lastEventId: "ev_7" });
    applyActiveTurnSnapshot("sess-1", activeTurn({
      state: "running",
      initialMessageId: "msg-1",
      lastEventId: "ev_9",
    }));

    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
      activeTurnId: "turn-1",
      activeMessageId: "msg-1",
      lastEventId: "ev_7",
      connectionState: "detached",
      isStreaming: true,
    });
  });

  it("shows a cancellation request without treating Worker execution as terminal", () => {
    applyActiveTurnSnapshot("sess-1", activeTurn({ state: "running", cancellationRequested: true }));

    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
      activeTurnId: "turn-1",
      isStreaming: true,
      connectionState: "cancelling",
    });
  });

  it("does not rewind a newer consumed cursor to an older running Turn", () => {
    useAppStore.getState().setStreamMeta("sess-1", {
      activeTurnId: "turn-1", activeMessageId: "msg-1", isStreaming: true,
      lastEventId: "ev_12", lastEventSeq: 12,
    });
    restoreActiveTurn("sess-1", runningTurn());
    expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
      lastEventId: "ev_12", lastEventSeq: 12,
    });
  });

  it("uses the canonical turn identity independently of message identity", () => {
    applyActiveTurnSnapshot("sess-1", activeTurn({}));
    applyStreamEvent(
      "sess-1",
      withMessage(itemStarted("tool-1", "tool_call", "acting", 10), "msg-new", "turn-new"),
    );

    expect(useAppStore.getState().streams["sess-1"]?.activeTurnId).toBe("turn-new");
  });

  it("restores pending action content from the running Turn record", () => {
    restoreActiveTurn("sess-1", runningTurn({
      state: "waitingForInput", pendingInput: { type: "userAction", action: pendingUserAction() },
    }));

    const stream = useAppStore.getState().streams["sess-1"];
    expect(stream?.pendingUserAction).toMatchObject({ actionId: "action-1" });
    const timeline = stream?.blocks.find((block) => block.kind === "timeline");
    expect(timeline).toMatchObject({
      kind: "timeline",
      items: expect.arrayContaining([expect.objectContaining({ itemId: "tool-1", status: "waitingForInput" }) as unknown]) as unknown,
    });
  });

  it("does not synthesize a timeline item when the event omits item id", () => {
    applyStreamEvent(
      "sess-1",
      waitingForUserAction(1, pendingUserAction({ itemId: undefined })),
    );

    const stream = useAppStore.getState().streams["sess-1"];
    expect(stream?.pendingUserAction).toMatchObject({ actionId: "action-1" });
    expect(stream?.blocks).toEqual([]);
  });

  it("links resumed tool results to the original call id", () => {
    applyStreamEvent("sess-1", itemStarted("tool-1", "tool_call", "acting", 10));
    applyStreamEvent("sess-1", waitingForUserAction(11));
    applyStreamEvent("sess-1", userInputStarted("resume-1", "approved", 12));
    applyStreamEvent("sess-1", toolResult("tool-1", "exit 0", 13));

    const timeline = useAppStore.getState().streams["sess-1"]?.blocks.find(
      (block) => block.kind === "timeline",
    );
    expect(timeline).toMatchObject({
      kind: "timeline",
      items: [expect.objectContaining({
        itemId: "tool-1",
        callId: "call-tool-1",
        output: "exit 0",
        status: "completed",
      }) as unknown],
    });
    expect(useAppStore.getState().streams["sess-1"]?.pendingUserAction).toBeUndefined();
  });

  it("continues rendering after a waiting turn resumes", () => {
    applyStreamEvent("sess-1", waitingForUserAction(1));
    applyStreamEvent("sess-1", userInputStarted("resume-1", "approved", 2));
    applyStreamEvent("sess-1", itemStarted("final-1", "assistant_text", "final_answer", 3));
    applyStreamEvent("sess-1", textDelta("final-1", "done", 4));

    expect(useAppStore.getState().streams["sess-1"]?.blocks).toEqual(expect.arrayContaining([
      expect.objectContaining({
        kind: "timeline",
        items: expect.arrayContaining([expect.objectContaining({ text: "done" }) as unknown]) as unknown,
      }) as unknown,
    ]));
  });
});

describe("live action blocks", () => {
  it("restores concurrent approvals and accepts one reply without pausing the stream", () => {
    useAppStore.getState().resetStream("sess-1");
    const snapshot = runningTurn({ messages: [{
      messageId: "requests", turnId: "turn-1", role: "agent", status: "inProgress",
      createdAt: 1, completedAt: null,
      blocks: ["action-1", "action-2"].map((actionId) => ({
        blockId: `block-${actionId}`, status: "running", startedAt: 1, completedAt: null,
        content: { type: "userAction", data: pendingUserAction({ actionId, itemId: undefined }) },
      })),
    }] });
    restoreActiveTurn("sess-1", snapshot);
    applyStreamEvent("sess-1", baseEvent({ type: "messageCompleted", data: {
      messageId: "reply-2", turnId: "turn-1", role: "user", status: "completed", createdAt: 2, completedAt: 2,
      blocks: [{ blockId: "reply-block", status: "completed", startedAt: 2, completedAt: 2,
        content: { type: "userContent", data: { type: "userActionResponse", actionId: "action-2",
          response: { type: "dynamicToolResult", response: { output: "ok", success: true } },
        } },
      }],
    } }, 10));
    const stream = useAppStore.getState().streams["sess-1"];
    const actions = stream?.blocks.flatMap((block) => block.kind === "timeline"
      ? block.items.flatMap((item) => item.kind === "user_action" ? [item.action] : []) : []);
    expect({ isStreaming: stream?.isStreaming, pending: stream?.pendingUserAction,
      actions: actions?.map(({ actionId, state }) => ({ actionId, state })),
    }).toEqual({ isStreaming: true, pending: undefined,
      actions: [{ actionId: "action-1", state: "pending" }, { actionId: "action-2", state: "responseAccepted" }],
    });
  });
});
