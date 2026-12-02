import { beforeEach, expect, it } from "vitest";

import { useAppStore } from "@/shared/store/app-store";
import { applyStreamEvent } from "../stream-events";
import { baseEvent, itemStarted, textDelta } from "./streaming-fixtures";

beforeEach(() => { useAppStore.getState().resetStream("sess-1"); });

it("replaces every segment of one text block and keeps empty snapshots authoritative", () => {
  applyStreamEvent("sess-1", itemStarted("answer-1", "assistant_text", "final_answer", 1));
  applyStreamEvent("sess-1", textDelta("answer-1", "draft", 2));
  applyStreamEvent("sess-1", itemStarted("tool-1", "tool_call", "acting", 3));
  applyStreamEvent("sess-1", textDelta("answer-1", " obsolete tail", 4));
  for (const [index, text] of ["edited", "edited", ""].entries()) {
    applyStreamEvent("sess-1", baseEvent({ type: "messageBlockDelta", data: {
      messageId: "msg-1", blockId: "answer-1", delta: { type: "textSnapshot", data: text },
    } }, 5 + index));
    const timeline = useAppStore.getState().streams["sess-1"]?.blocks.find((block) => block.kind === "timeline");
    const answers = timeline?.kind === "timeline" ? timeline.items.filter((item) => item.sourceItemId === "answer-1") : [];
    expect(answers).toMatchObject([{ itemId: "answer-1", text }]);
  }
  applyStreamEvent("sess-1", textDelta("answer-1", "final", 8));
  const timeline = useAppStore.getState().streams["sess-1"]?.blocks.find((block) => block.kind === "timeline");
  expect(timeline?.kind === "timeline" && timeline.items.filter((item) => item.sourceItemId === "answer-1"))
    .toMatchObject([{ text: "final" }]);
});
