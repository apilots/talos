// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from "vitest";
import { createElement } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import { AppProtocol } from "@talos/sdk-core";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "../stream-events";
import { buildSessionBlocks } from "../hooks/useSessionBlocks";
import { useAppStore } from "@/shared/store/app-store";
import { systemNoticeMessage } from "@/shared/i18n/systemNoticeMessage";
import { MessageList } from "@/widgets/message-list/MessageList";
import { baseEvent, historyTextItem, primaryOutcome, sessionHistory, turnCompleted } from "./streaming-fixtures";

beforeEach(() => useAppStore.setState({ streams: {} }));
afterEach(cleanup);

it("preserves success and a warning's historical position across later Turns", () => {
  const record = {
    eventId: "ev_10", eventSeq: 10, persistedAt: 10,
    event: { type: "systemNotice", data: {
      identity: { sessionId: "sess-1", turnId: "turn-1" }, occurredAt: 10,
      notice: { level: "warning", content: { type: "error", data: {
        code: AppProtocol.ErrorCode.InternalError, message: "Usage could not be saved.", localization: null,
      } } },
    } },
  } satisfies AppProtocol.TimelineEvent;
  applyStreamEvent("sess-1", turnCompleted(9));
  const completed = useAppStore.getState().streams["sess-1"];
  applyStreamEvent("sess-1", record);
  applyStreamEvent("sess-1", record);
  const stream = useAppStore.getState().streams["sess-1"];
  const expectedNotice = { id: "notice-ev_10", kind: "notice", notice: record.event.data.notice, live: false };
  expect(stream.blocks.filter((block) => block.kind === "notice")).toEqual([expectedNotice]);
  expect({ running: stream.isStreaming, error: stream.error, turn: stream.activeTurnId })
    .toEqual({ running: completed.isStreaming, error: completed.error, turn: completed.activeTurnId });
  const history = sessionHistory([historyTextItem("answer", "assistant_text", "final_answer", "Saved answer")]);
  history.data[0].notices = [record];
  const later = sessionHistory([historyTextItem("later-answer", "assistant_text", "final_answer", "Later answer")]).data[0];
  later.identity.turnId = "turn-2";
  later.completedEventSeq = 20;
  for (const message of later.result.result.messages) {
    message.turnId = "turn-2";
    message.messageId = `later-${message.messageId}`;
  }
  history.data.push(later);
  applyStreamEvent("sess-1", { ...record, eventId: "ev_21", eventSeq: 21, persistedAt: 21 });
  const blocks = buildSessionBlocks({ sessionId: "sess-1", streamState: useAppStore.getState().streams["sess-1"], history: buildBlocksFromHistorySnapshot(history),
    waitingResponseTitle: "Waiting", waitingResponseDetail: "", stoppingResponseTitle: "Stopping", stoppingResponseDetail: "" });
  expect(blocks.filter((block) => block.kind === "notice")).toEqual([expectedNotice, { ...expectedNotice, id: "notice-ev_21" }]);
  render(createElement(MessageList, { blocks, emptyTitle: "Empty", emptyDetail: "" }));
  expect(screen.getAllByText(/^(Saved answer|Later answer|Usage could not be saved\.)$/)
    .map((element) => element.textContent)).toMatchInlineSnapshot(`
      [
        "Saved answer",
        "Usage could not be saved.",
        "Later answer",
        "Usage could not be saved.",
      ]
    `);
  useAppStore.getState().resetLiveResponse("sess-1");
  expect(useAppStore.getState().streams["sess-1"].blocks).toEqual(blocks.filter((block) => block.kind === "notice"));
});


it("restores placement notices before the next agent output", () => {
  const history = sessionHistory([historyTextItem("answer", "assistant_text", "final_answer", "Saved answer")]);
  const placement = (eventSeq: number, turnId: string): AppProtocol.TimelineEvent => ({
    eventId: `ev_${eventSeq}`, eventSeq, persistedAt: eventSeq,
    event: { type: "systemNotice", data: {
      identity: { sessionId: "sess-1", turnId }, occurredAt: eventSeq,
      notice: { level: "info", content: {
        type: "gitPlacement",
        data: { operationId: turnId, action: "branch", status: { kind: "started" } },
      } },
    } },
  });
  history.data[0].precedingNotices = [placement(3, "unadmitted"), placement(4, "turn-1")];
  const { blocks } = buildBlocksFromHistorySnapshot(history);
  expect(blocks.slice(0, 2).map((block) => block.id)).toEqual(["notice-ev_3", "notice-ev_4"]);
  render(createElement(MessageList, { blocks, emptyTitle: "Empty", emptyDetail: "" }));
  expect(screen.getAllByText(/^(Creating branch|Saved answer)/)
    .map((element) => element.textContent)).toEqual(["Creating branch…", "Creating branch…", "Saved answer"]);
});

it("retains a turn prompt warning in the same process position through live and history projection", () => {
  const notice: AppProtocol.AgentSystemNotice = { level: "warning", content: { type: "promptWarning", data: {
    message: "Prompt bootstrap file is missing: IDENTITY.md",
    warning: { type: "bootstrapFileMissing", file: "identity" },
  } } };
  const blocks: AppProtocol.AgentMessageBlock[] = [
    historyTextItem("before", "assistant_text", "commentary", "Before"),
    { blockId: "warning", status: "completed", startedAt: 1, completedAt: 2,
      content: { type: "systemNotice", data: notice } },
    historyTextItem("after", "assistant_text", "commentary", "After"),
  ];
  const history = sessionHistory(blocks);
  const message = history.data[0].result.result.messages[0];
  applyStreamEvent("sess-1", baseEvent({ type: "messageCompleted", data: message }, 1));
  const live = useAppStore.getState().streams["sess-1"].blocks;
  const replay = buildBlocksFromHistorySnapshot(history).blocks;
  for (const projected of [live, replay]) {
    const timeline = projected.find((block) => block.kind === "timeline");
    expect(timeline?.items.map((item) => item.itemId)).toEqual(["before", "warning", "after"]);
    expect(timeline?.items[1]).toMatchObject({ kind: "system_notice", notice });
    expect(projected.filter((block) => block.kind === "notice")).toEqual([]);
  }
});

it("keeps the delegation label separate from the public acknowledgement", () => {
  const history = sessionHistory([]);
  history.data = [applyStreamEvent("sess-1", primaryOutcome(1, {
    kind: "handoff", requestId: "a", agentIds: ["peer"], text: "Checking now.",
  }))!];
  const { blocks } = buildBlocksFromHistorySnapshot(history);
  const label = blocks.find(block => block.kind === "notice");
  expect(systemNoticeMessage(label!.notice, new Map([["peer", "Ada"]]))).toBe("Working with Ada");
  render(createElement(MessageList, { blocks, emptyTitle: "Empty", emptyDetail: "" }));
  expect(screen.getAllByText("Checking now.")).toHaveLength(1);
});

it("keeps one exchange through clarification, local work and settlement with delivered files", () => {
  function outcome(eventSeq: number, data: AppProtocol.PrimaryTurnOutcomeNotice) {
    return applyStreamEvent("sess-1", primaryOutcome(eventSeq, data))!;
  }
  const history = sessionHistory([]);
  history.data = [
    outcome(1, { kind: "handoff", requestId: "a", agentIds: ["first"] }),
    outcome(2, { kind: "handoff", requestId: "b", agentIds: ["other"] }),
    outcome(3, { kind: "handoff", requestId: "a", agentIds: ["first", "local"] }),
    outcome(4, { kind: "activity", requestId: "a", agentIds: ["first"] }),
    outcome(5, { kind: "activity", requestId: "incoming", agentIds: ["peer"] }),
  ];
  expect(buildBlocksFromHistorySnapshot(history).blocks.map(block => block.id)).toEqual(["notice-ev_1", "notice-ev_2", "notice-ev_3", "notice-ev_5"]);
  expect(useAppStore.getState().streams["sess-1"].lastOutcome).toBeUndefined();
  history.data.push(outcome(6, { kind: "reply", requestId: "a", agentIds: [], text: "Done", fileIds: ["report"] }));
  expect(useAppStore.getState().streams["sess-1"].lastOutcome?.status).toBe("completed");
  expect(useAppStore.getState().streams["sess-1"].isStreaming).toBe(false);
  const replay = buildBlocksFromHistorySnapshot(history);
  const render = (history: typeof replay) => buildSessionBlocks({
    sessionId: "sess-1", streamState: useAppStore.getState().streams["sess-1"], history,
    waitingResponseTitle: "Waiting", waitingResponseDetail: "", stoppingResponseTitle: "Stopping", stoppingResponseDetail: "",
  });
  expect(render(replay)).toEqual(replay.blocks);
  expect(replay.blocks).toMatchObject([
    { id: "notice-ev_1", occurredAt: 1, notice: { content: { data: { agentIds: ["first"] } } } },
    { id: "notice-ev_2" },
    { id: "notice-ev_3", occurredAt: 3, notice: { content: { data: { agentIds: ["local"] } } } },
    { id: "notice-ev_5" },
    { kind: "timeline", items: [{ text: "Done" }] },
    { kind: "notice", notice: { content: { data: { fileIds: ["report"] } } } },
  ]);
  history.data.push(outcome(7, { kind: "stopped", requestId: "b", agentIds: [] }));
  const settled = buildBlocksFromHistorySnapshot(history);
  expect(render(settled)).toEqual(settled.blocks);
  expect(useAppStore.getState().streams["sess-1"].lastOutcome).toBeUndefined();

  outcome(8, { kind: "reply", requestId: "c", agentIds: [], text: " " });
  expect(useAppStore.getState().streams["sess-1"].lastOutcome).toBeUndefined();
  outcome(9, { kind: "reply", requestId: "d", agentIds: [], text: " ", fileIds: ["report"] });
  expect(useAppStore.getState().streams["sess-1"].lastOutcome?.status).toBe("completed");
});
