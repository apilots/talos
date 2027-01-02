import { beforeEach, expect, it } from "vitest";
import { AppProtocol } from "@talos/sdk-core";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "../stream-events";
import { useAppStore } from "@/shared/store/app-store";
import { baseEvent, historyTextItem, sessionHistory, turnCompleted } from "./streaming-fixtures";

beforeEach(() => useAppStore.setState({ streams: {} }));

it.each([
  [AppProtocol.ErrorCode.InternalError, false],
  [AppProtocol.ErrorCode.Cancelled, false],
  [AppProtocol.ErrorCode.Cancelled, true],
] as const)("preserves errors without confirming an answer for %s (partial text %s)", (code, partial) => {
  const error: AppProtocol.ApiError = {
    code, message: "The response stream ended before a terminal frame arrived.", localization: null,
  };
  const history = sessionHistory(partial ? [historyTextItem("partial", "assistant_text", "final_answer", "Stopped here")] : []);
  for (const data of history.data[0].result.result.messages) {
    applyStreamEvent("sess-1", baseEvent({ type: "messageCompleted", data }, 1));
  }
  const record = turnCompleted(2);
  record.event.data.payload = { type: "turnFailed", data: { error, retryable: false } };
  const failed = applyStreamEvent("sess-1", record);
  if (!failed) throw new Error("Missing terminal Turn");
  const live = useAppStore.getState().streams["sess-1"];
  const restored = buildBlocksFromHistorySnapshot({ ...history, data: [failed] }).blocks;
  expect(live.error).toEqual(error);
  expect(live.lastOutcome?.status).toBe(code === AppProtocol.ErrorCode.Cancelled ? "stopped" : "failed");
  expect(restored.filter((block) => block.kind === "timeline").map((block) => block.error)).toEqual([error]);
  for (const blocks of [live.blocks, restored]) {
    const timeline = blocks.find((block) => block.kind === "timeline");
    expect(timeline?.completedTurnId).toBeUndefined();
    if (partial) expect(timeline?.items[0]).toMatchObject({ text: "Stopped here" });
  }
});

it("does not settle a newer live Turn when an older terminal event arrives", () => {
  const store = useAppStore.getState();
  store.setStreamMeta("sess-1", { isStreaming: true, activeTurnId: "new-turn" });
  const record = turnCompleted(2);
  record.event.data.identity.turnId = "old-turn";
  expect(applyStreamEvent("sess-1", record)).toBeUndefined();
  expect(useAppStore.getState().streams["sess-1"]).toMatchObject({
    isStreaming: true, activeTurnId: "new-turn", lastEventSeq: 2,
  });
  expect(useAppStore.getState().streams["sess-1"].lastOutcome).toBeUndefined();
});
