// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { MessageList } from "@/widgets/message-list/MessageList";
import { resetTalosClientFactory, setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";

describe("MessageList user actions", () => {
  afterEach(() => { cleanup(); resetTalosClientFactory(); });

  it("withdraws only the selected steer and reports a delivery race without cancelling the Turn", async () => {
    const withdrawInput = vi.fn().mockResolvedValue({ outcome: "alreadyDelivered" });
    const cancel = vi.fn();
    setTalosClientFactory(() => ({ turns: { withdrawInput }, sessions: { cancel } }) as unknown as TalosWebClient);
    render(<MessageList emptyDetail="" emptyTitle="" blocks={["first", "second"].map(id => ({
      kind: "user", id, messageId: id, turnId: "turn", text: id, fileIds: [],
      steering: { sessionId: "session", status: "pending" },
    }))} />);
    expect(screen.getAllByText("Steering conversation")).toHaveLength(2);
    fireEvent.keyDown(screen.getByRole("button", { name: "Actions for second" }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Withdraw message" }));
    expect(await screen.findByText("Already delivered. This message can no longer be withdrawn.")).toBeTruthy();
    expect(withdrawInput).toHaveBeenCalledExactlyOnceWith({
      identity: { sessionId: "session", turnId: "turn" }, messageId: "second", clientRequestId: expect.any(String) as string,
    });
    expect(cancel).not.toHaveBeenCalled();
  });

  it("keeps the current thinking indicator above a pending steer", () => {
    render(<MessageList presentation="agent" emptyDetail="" emptyTitle="" blocks={[
      { kind: "timeline", id: "active", live: true, items: [] },
      { kind: "user", id: "pending", turnId: "turn", messageId: "pending", text: "Follow up", fileIds: [],
        steering: { sessionId: "session", status: "pending" } },
    ]} />);
    expect(screen.getByTestId("agent-thinking-indicator")).toBeTruthy();
  });

  it("marks user messages as scroll anchors with their render identity", () => {
    const { container } = render(
      <MessageList
        blocks={[{
          id: "user-message-1",
          kind: "user",
          text: "Keep this prompt stable.",
          fileIds: [],
          live: true,
        }]}
        emptyDetail=""
        emptyTitle=""
      />,
    );

    expect(
      container.querySelector('[data-chat-user-block-id="user-message-1"]'),
    ).not.toBeNull();
  });

  it("keeps waitingForInput tool steps visible in timeline without embedding interactive action panels", () => {
    const { container, getByText } = render(
      <MessageList
        blocks={[{
          id: "turn-waiting",
          kind: "timeline",
          live: true,
          items: [{
            itemId: "form-item",
            kind: "tool_call",
            phase: "acting",
            status: "waitingForInput",
            callId: "call-form",
            toolName: "AskUserForm",
            arguments: null,
            progress: [],
            startedAtMs: 1,
            prompt: "Deploy Config",
          }],
        }]}
        emptyDetail=""
        emptyTitle=""
      />,
    );

    expect(getByText("Waiting for input")).toBeTruthy();
    expect(screen.getByText(/AskUserForm/)).toBeTruthy();
    expect(container.querySelector("[data-user-action]")).toBeNull();
  });
});
