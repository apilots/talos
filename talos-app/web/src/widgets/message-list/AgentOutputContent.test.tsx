// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it } from "vitest";
import type { AgentMessage, AgentMessageBlockContent } from "@talos/sdk-core";

import { useAppStore } from "@/shared/store/app-store";
import { applyStreamEvent, restoreActiveTurn } from "@/features/chat/stream-events";
import { activeTurn, baseEvent } from "@/features/chat/__tests__/streaming-fixtures";
import { MessageList } from "./MessageList";

beforeEach(() => {
  useAppStore.getState().resetStream("sess-1");
  useAppStore.setState({ workspaceOwner: null, workspaceSnapshots: {}, workspaceWindows: [], workspaceActiveKey: null, workspaceOpen: false });
});
afterEach(cleanup);

it("keeps ordered file outputs outside collapsed activity through live events and snapshot recovery", () => {
  const contents: AgentMessageBlockContent[] = [
    { type: "reasoning", data: { text: "Inspecting" } },
    { type: "assistantText", data: { phase: "finalAnswer", text: "Ready" } },
    { type: "attachment", data: { fileId: "report-1", mimeType: "application/pdf", label: "Build report", role: "user" } },
    { type: "resourceReference", data: { uri: "mcp://docs/build", mimeType: "text/markdown", title: "Build notes", role: "reasoning" } },
    { type: "resourceReference", data: { uri: "javascript:alert(1)", mimeType: null, title: "Unsafe source", role: "assistant" } },
    { type: "resourceReference", data: { uri: "https://example.test/reference", mimeType: null, title: "Reference", role: "assistant" } },
  ];
  const message: AgentMessage = { messageId: "outputs", turnId: "turn-1", role: "agent", status: "completed", createdAt: 1, completedAt: 2,
    blocks: contents.map((content, index) => ({ blockId: `output-${index}`, content, status: "completed", startedAt: 1, completedAt: 2 })),
  };
  for (const [index, block] of message.blocks.entries()) {
    applyStreamEvent("sess-1", baseEvent({ type: "messageBlockStarted", data: { messageId: message.messageId, block } }, index + 1));
  }
  const view = () => <MessageList blocks={useAppStore.getState().streams["sess-1"].blocks} emptyDetail="" emptyTitle="" />;
  const { container, rerender } = render(view());
  fireEvent.click(screen.getByRole("button", { name: /Working/ }));
  const file = screen.getByRole("link", { name: "Build report" });
  expect(file).toBeVisible();
  expect(file).toHaveAttribute("href", "talos-file://report-1");
  expect(screen.getByText("User attachment")).toBeVisible();
  expect(screen.queryByText("Inspecting")).toBeNull();
  expect(container.querySelectorAll('[data-response-surface], [data-agent-output]')[0]).toHaveTextContent("Ready");
  fireEvent.click(file);
  expect(useAppStore.getState().workspaceWindows).toEqual([{ kind: "file", fileId: "report-1" }]);
  expect(screen.queryByRole("link", { name: "Build notes" })).toBeNull();
  expect(screen.queryByRole("link", { name: "Unsafe source" })).toBeNull();
  expect(screen.getByRole("link", { name: "Reference" })).toHaveAttribute("href", "https://example.test/reference");

  useAppStore.getState().resetStream("sess-1");
  restoreActiveTurn("sess-1", activeTurn({ messages: [message], lastEventSeq: 10, lastSequence: 10 }));
  rerender(view());
  expect(screen.getAllByRole("link", { name: "Build report" })).toHaveLength(1);
  expect(screen.getByText("mcp://docs/build")).toBeVisible();
  expect(screen.getByText("Reasoning attachment")).toBeVisible();
});
