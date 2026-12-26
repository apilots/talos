import { beforeEach, describe, expect, it } from "vitest";

import { buildSessionBlocks } from "../hooks/useSessionBlocks";
import { applyStreamEvent, buildBlocksFromHistorySnapshot } from "../stream-events";
import { useAppStore } from "@/shared/store/app-store";
import {
  historyUserInputItem,
  sessionHistory,
  userInputStarted,
} from "./streaming-fixtures";

describe("timeline attachment events", () => {
  beforeEach(() => {
    useAppStore.getState().resetStream("sess-1");
  });

  it.each([
    { text: "", fileIds: ["file-1"] },
    { text: "Review both", fileIds: ["doc", "image"] },
  ])("preserves ordered files across live and restored history ($text)", ({ text, fileIds }) => {
    applyStreamEvent("sess-1", userInputStarted("input-1", text, 1, fileIds));

    expect(useAppStore.getState().streams["sess-1"]?.blocks).toContainEqual(
      expect.objectContaining({
        kind: "user",
        text,
        fileIds,
      }),
    );

    const restored = buildSessionBlocks({
      sessionId: "sess-1",
      history: buildBlocksFromHistorySnapshot(sessionHistory([
        ...historyUserInputItem("input-1", text, fileIds),
      ])),
      waitingResponseDetail: "waiting detail",
      waitingResponseTitle: "waiting title",
      stoppingResponseDetail: "stopping detail",
      stoppingResponseTitle: "stopping title",
    });

    expect(restored).toContainEqual(
      expect.objectContaining({
        kind: "user",
        text,
        fileIds,
      }),
    );
  });
});
