// @vitest-environment jsdom

import { beforeEach, describe, expect, it } from "vitest";

import {
  baseEvent,
  historyTextItem,
  itemStarted,
  sessionHistory,
  textDelta,
  turnCompleted,
  userInputStarted,
} from "../__tests__/streaming-fixtures";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "../stream-events";
import { useAppStore } from "@/shared/store/app-store";
import { buildSessionBlocks } from "./useSessionBlocks";
import {
  bindSubmissionAck,
  createRowIdentityLedger,
  registerLocalSubmission,
} from "./rowIdentityLedger";

describe("buildSessionBlocks", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1");
  });

  it("renders one user block when history and the live stream own the same message", () => {
    useAppStore.getState().setPendingInput("sess-1", {
      text: "single input",
      fileIds: [],
      clientMessageId: "client-1",
      serverMessageId: "msg-input-1",
      phase: "accepted",
    });
    applyStreamEvent("sess-1", userInputStarted("input-1", "single input", 1));
    applyStreamEvent("sess-1", itemStarted("thinking-1", "assistant_text", "commentary", 2));
    applyStreamEvent("sess-1", textDelta("thinking-1", "Working.", 3));

    const blocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(sessionHistory([
        historyTextItem("input-1", "user_input", "input", "single input"),
      ])),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });

    expect(blocks.filter((block) => block.kind === "user")).toEqual([
      expect.objectContaining({ id: "user-turn-1-msg-input-1", text: "single input" }) as unknown,
    ]);
  });

  it("reconciles interleaved same-turn inputs and model work by timeline item", () => {
    applyStreamEvent("sess-1", userInputStarted("input-1", "initial", 1));
    applyStreamEvent("sess-1", itemStarted("thinking-1", "assistant_text", "commentary", 2));
    applyStreamEvent("sess-1", textDelta("thinking-1", "before steer", 3));
    applyStreamEvent("sess-1", userInputStarted("input-2", "steer", 4));
    applyStreamEvent("sess-1", itemStarted("answer-1", "assistant_text", "final_answer", 5));
    applyStreamEvent("sess-1", textDelta("answer-1", "after steer", 6));

    const blocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(sessionHistory([
        historyTextItem("input-1", "user_input", "input", "initial"),
        historyTextItem("thinking-1", "assistant_text", "commentary", "before steer"),
        historyTextItem("input-2", "user_input", "input", "steer"),
        historyTextItem("answer-1", "assistant_text", "final_answer", "after steer"),
      ])),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });

    expect(blocks).toEqual([
      expect.objectContaining({ id: "user-turn-1-msg-input-1", text: "initial" }) as unknown,
      expect.objectContaining({
        id: "timeline-sess-1-turn-1-msg-input-1",
        items: [expect.objectContaining({ text: "before steer" }) as unknown],
      }) as unknown,
      expect.objectContaining({ id: "user-turn-1-msg-input-2", text: "steer" }) as unknown,
      expect.objectContaining({
        id: "timeline-sess-1-turn-1-msg-input-2",
        items: [expect.objectContaining({ text: "after steer" }) as unknown],
      }) as unknown,
    ]);
  });

  it("confirms only the last segment after a steer, even without a metrics event", () => {
    const history = sessionHistory([
      historyTextItem("input", "user_input", "input", "Start"),
      historyTextItem("first", "assistant_text", "final_answer", "First answer"),
      historyTextItem("steer", "user_input", "input", "Continue"),
      historyTextItem("last", "assistant_text", "final_answer", "Last answer"),
    ]);
    const messages = history.data[0].result.result.messages;
    messages.forEach((data, index) => {
      applyStreamEvent("sess-1", baseEvent({ type: "messageCompleted", data }, index + 1));
    });
    const live = () => useAppStore.getState().streams["sess-1"].blocks;
    const owners = (blocks: ReturnType<typeof live>) =>
      blocks.filter((block) => block.kind === "timeline").map((block) => block.completedTurnId);
    expect(owners(live())).toEqual([undefined, undefined]);

    applyStreamEvent("sess-1", turnCompleted(messages.length + 1));
    expect(owners(live())).toEqual([undefined, "turn-1"]);
    expect(owners(buildBlocksFromHistorySnapshot(history).blocks)).toEqual([undefined, "turn-1"]);
  });

  it("renders an attachment-only pending input after admission", () => {
    useAppStore.getState().setPendingInput("sess-1", {
      text: "",
      fileIds: ["file-1"],
      clientMessageId: "client-1",
      serverMessageId: "message-1",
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

    expect(blocks).toContainEqual(
      expect.objectContaining({
        kind: "user",
        text: "",
        fileIds: ["file-1"],
      }),
    );
  });

  it("preserves one stable rowKey across optimistic ACK -> live messageStarted -> history without duplicate rows", () => {
    let rowIdentities = registerLocalSubmission(createRowIdentityLedger(), {
      clientMessageId: "client-stable-1",
      clientRequestId: "req-stable-1",
      visible: true,
    }).ledger;
    rowIdentities = bindSubmissionAck(rowIdentities, {
      clientMessageId: "client-stable-1",
      clientRequestId: "req-stable-1",
      messageId: "msg-input-1",
      visible: true,
    }).ledger;

    useAppStore.getState().setPendingInput("sess-1", {
      text: "hello world",
      fileIds: [],
      clientMessageId: "client-stable-1",
      clientRequestId: "req-stable-1",
      serverMessageId: "msg-input-1",
      rowKey: "client-stable-1",
      phase: "accepted",
    });
    useAppStore.getState().setStreamMeta("sess-1", { rowIdentities, isStreaming: true });

    // Phase 1: optimistic accepted row (before messageStarted)
    const optimisticBlocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(undefined),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });
    const optimisticUser = optimisticBlocks.filter((b) => b.kind === "user");
    expect(optimisticUser).toHaveLength(1);
    expect(optimisticUser[0].rowKey).toBe("client-stable-1");

    // Phase 2: live messageStarted arrives
    applyStreamEvent("sess-1", userInputStarted("input-1", "hello world", 1));
    const liveBlocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(undefined),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });
    const liveUser = liveBlocks.filter((b) => b.kind === "user");
    expect(liveUser).toHaveLength(1);
    expect(liveUser[0].rowKey).toBe("client-stable-1");

    // Phase 3: History snapshot arrives
    const historyBlocks = buildSessionBlocks({
      sessionId: "sess-1",
      streamState: useAppStore.getState().streams["sess-1"],
      history: buildBlocksFromHistorySnapshot(sessionHistory([
        historyTextItem("input-1", "user_input", "input", "hello world"),
      ])),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });
    const historyUser = historyBlocks.filter((b) => b.kind === "user");
    expect(historyUser).toHaveLength(1);
    expect(historyUser[0].rowKey).toBe("client-stable-1");
  });
});
