import type { AgentMessageBlock } from "@talos/sdk-core";
import { beforeEach, describe, expect, it } from "vitest";

import { useAppStore } from "@/shared/store/app-store";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "../stream-events";
import { baseEvent, itemStarted, sessionHistory, textDelta, textSnapshot } from "./streaming-fixtures";

describe("timeline content snapshots", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1");
  });

  it("preserves typed attachments and references during live completion and history replay", () => {
    const blocks: AgentMessageBlock[] = [
      {
        blockId: "attachment",
        status: "completed",
        startedAt: 1,
        completedAt: 2,
        content: {
          type: "attachment",
          data: { fileId: "audio", mimeType: "audio/wav", label: "Recording", role: "assistant" },
        },
      },
      {
        blockId: "reference",
        status: "completed",
        startedAt: 1,
        completedAt: 2,
        content: {
          type: "resourceReference",
          data: { uri: "urn:external", title: "Reference", mimeType: null, role: "reasoning" },
        },
      },
    ];
    applyStreamEvent("sess-1", baseEvent({
      type: "messageCompleted",
      data: {
        messageId: "rich",
        turnId: "turn-1",
        role: "agent",
        status: "completed",
        blocks,
        createdAt: 1,
        completedAt: 2,
      },
    }, 1));
    const live = useAppStore.getState().streams["sess-1"]?.blocks.find(block => block.kind === "timeline");
    const replay = buildBlocksFromHistorySnapshot(sessionHistory(blocks)).blocks.find(block => block.kind === "timeline");
    for (const timeline of [live, replay]) {
      expect(timeline).toMatchObject({
        items: blocks.map(block => ({ kind: "rich_content", itemId: block.blockId, content: block.content })),
      });
    }
  });

  it("replaces all streamed text segments without dropping intervening tools", () => {
    applyStreamEvent("sess-1", itemStarted("thinking-1", "reasoning", "thinking", 1));
    applyStreamEvent("sess-1", textDelta("thinking-1", "old before", 2));
    applyStreamEvent("sess-1", itemStarted("tool-1", "tool_call", "acting", 3));
    applyStreamEvent("sess-1", textDelta("thinking-1", "old after", 4));
    applyStreamEvent("sess-1", textSnapshot("thinking-1", "corrected thought", 5));
    const timeline = useAppStore.getState().streams["sess-1"]?.blocks.find(block => block.kind === "timeline");
    expect(timeline?.kind === "timeline" ? timeline.items.map(item => (
      item.kind === "tool_call" ? item.itemId : ("text" in item ? item.text : "")
    )) : []).toEqual(["corrected thought", "tool-1"]);
    applyStreamEvent("sess-1", textSnapshot("thinking-1", "", 6));
    const cleared = useAppStore.getState().streams["sess-1"]?.blocks.find(block => block.kind === "timeline");
    expect(cleared?.kind === "timeline" ? cleared.items.flatMap(item => (
      item.kind === "reasoning" ? [item.text] : []
    )) : []).toEqual([""]);
  });
});
