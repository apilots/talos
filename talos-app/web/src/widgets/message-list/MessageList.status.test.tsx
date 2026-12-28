// @vitest-environment jsdom

import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import "@/shared/i18n/setup";
import { MessageList } from "@/widgets/message-list/MessageList";

describe("MessageList timeline status", () => {
  afterEach(cleanup);
  it("renders queued tool calls without marking them as running", () => {
    const { queryByText } = render(
      <MessageList
        blocks={[
          {
            id: "timeline-queued-tool",
            kind: "timeline",
            live: true,
            items: [
              {
                itemId: "tool-queued",
                kind: "tool_call",
                phase: "acting",
                status: "queued",
                callId: "call-queued",
                toolName: "Read",
                arguments: { file: "README.md" },
                progress: [],
                startedAtMs: 20,
              },
            ],
          },
        ]}
        emptyDetail=""
        emptyTitle=""
      />,
    );

    expect(screen.getByText("Queued")).not.toBeNull();
    expect(queryByText("Running")).toBeNull();
  });

  it("shows a subtle pulsing thinking indicator in Agent chat without streamed reasoning or expandable tool traces", () => {
    const view = render(
      <MessageList
        presentation="agent"
        blocks={[
          { id: "u1", kind: "user", text: "Summarize the build", fileIds: [] },
          {
            id: "timeline-agent-live",
            kind: "timeline",
            live: true,
            items: [
              { itemId: "r1", kind: "reasoning", phase: "thinking", status: "running", text: "Private reasoning", startedAtMs: 10 },
              {
                itemId: "tool-1",
                kind: "tool_call",
                phase: "acting",
                status: "running",
                callId: "c1",
                toolName: "Read",
                arguments: { file: "README.md" },
                progress: [],
                startedAtMs: 20,
              },
            ],
          },
        ]}
        emptyDetail=""
        emptyTitle=""
      />,
    );

    expect(screen.getByTestId("agent-thinking-indicator")).not.toBeNull();
    expect(screen.queryByText("Private reasoning")).toBeNull();
    expect(screen.queryByText("Read")).toBeNull();

    view.rerender(
      <MessageList
        presentation="agent"
        blocks={[
          { id: "u1", kind: "user", text: "Summarize the build", fileIds: [] },
          {
            id: "timeline-agent-done",
            kind: "timeline",
            live: false,
            metrics: {
              state: "completed", modelRounds: 2, toolCalls: 1, toolSuccesses: 1, toolErrors: 0,
              context: null, durationMs: 40,
              usage: { input_tokens: 12, output_tokens: 4, total_tokens: 16, cache_creation_input_tokens: null, cache_read_input_tokens: null },
            },
            items: [
              { itemId: "r1", kind: "reasoning", phase: "thinking", status: "completed", text: "Private reasoning", startedAtMs: 10, completedAtMs: 15 },
              {
                itemId: "tool-1",
                kind: "tool_call",
                phase: "acting",
                status: "completed",
                callId: "c1",
                toolName: "Read",
                arguments: { file: "README.md" },
                progress: [],
                startedAtMs: 20,
                completedAtMs: 40,
              },
              { itemId: "a1", kind: "assistant_text", phase: "final_answer", status: "completed", text: "Build is green.", startedAtMs: 45, completedAtMs: 50 },
            ],
          },
        ]}
        emptyDetail=""
        emptyTitle=""
      />,
    );

    expect(screen.queryByTestId("agent-thinking-indicator")).toBeNull();
    expect(screen.getByText("Build is green.")).not.toBeNull();
    expect(screen.queryByLabelText("Turn average execution metrics")).toBeNull();
    expect(screen.queryByRole("button", { name: /Worked for/ })).toBeNull();
    expect(screen.queryByText("Private reasoning")).toBeNull();
    expect(screen.queryByText("Read")).toBeNull();
  });
});
