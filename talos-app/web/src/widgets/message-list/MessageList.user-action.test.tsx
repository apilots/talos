// @vitest-environment jsdom

import { cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import "@/shared/i18n/setup";
import { UserActionPanel } from "@/features/chat";
import { MessageList } from "@/widgets/message-list/MessageList";

describe("MessageList user actions", () => {
  afterEach(cleanup);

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


  it("shows the native approval prompt once and keeps the individual options", () => {
    const title = "Write report.txt";
    const { getByText, getByRole } = render(<MessageList
      emptyDetail="" emptyTitle=""
      blocks={[{ id: "turn", kind: "timeline", live: true, items: [{
        itemId: "write", kind: "tool_call", phase: "acting", status: "waitingForInput",
        callId: "call", toolName: "Write", arguments: null, progress: [], startedAtMs: 1, prompt: title,
      }] }]}
      pendingUserAction={{ actionId: "approve", itemId: "write", callId: "call", state: "pending",
        params: { type: "externalPermission", params: {
          title, description: title, subject: { type: "toolCall", title, callId: "call" },
          options: [{ id: "yes", kind: "allowOnce", label: "Allow once" }],
        } },
      }}
      renderUserAction={action => <UserActionPanel action={action} onSubmit={() => undefined} />}
    />);
    expect(getByText(title)).toBeTruthy();
    expect(getByRole("button", { name: "Allow once" })).toBeTruthy();
  });

  it("attaches a pending user action only to its backend timeline item id", () => {
    const { container } = render(
      <MessageList
        blocks={[
          {
            id: "timeline-user-action",
            kind: "timeline",
            live: true,
            items: [
              {
                itemId: "tool-other",
                kind: "tool_call",
                phase: "acting",
                status: "waitingForInput",
                callId: "call-shared",
                toolName: "Bash",
                arguments: null,
                progress: [],
                startedAtMs: 1,
              },
              {
                itemId: "tool-target",
                kind: "tool_call",
                phase: "acting",
                status: "waitingForInput",
                callId: "call-shared",
                toolName: "Bash",
                arguments: null,
                progress: [],
                startedAtMs: 2,
              },
            ],
          },
        ]}
        emptyDetail=""
        emptyTitle=""
        pendingUserAction={{
          actionId: "action-1",
          itemId: "tool-target",
          callId: "call-shared",
          state: "pending",
          params: {
            type: "dynamicToolResult",
            params: { toolName: "Bash" },
          },
        }}
        renderUserAction={() => <div data-user-action="true">Approval</div>}
      />,
    );

    const other = container.querySelector('[data-timeline-item-key="timeline-user-action:tool-other"]');
    const target = container.querySelector('[data-timeline-item-key="timeline-user-action:tool-target"]');
    expect(other?.querySelector('[data-user-action="true"]')).toBeNull();
    expect(target?.querySelector('[data-user-action="true"]')).not.toBeNull();
  });

  it("renders a form user action in pending and finished timeline states without duplicating its prompt", () => {
    const title = "Deploy Config";
    const formAction = {
      actionId: "form-1",
      itemId: "form-item",
      callId: "call-form",
      state: "pending" as const,
      params: {
        type: "form" as const,
        params: {
          title,
          description: "Set rollout options",
          fields: [
            {
              name: "confirm",
              label: "Confirm",
              description: null,
              required: true,
              kind: { type: "boolean" as const, default: true },
            },
          ],
        },
      },
    };
    const blocks = [{
      id: "turn-form",
      kind: "timeline" as const,
      live: true,
      items: [{
        itemId: "form-item",
        kind: "tool_call" as const,
        phase: "acting" as const,
        status: "waitingForInput" as const,
        callId: "call-form",
        toolName: title,
        arguments: null,
        progress: [],
        startedAtMs: 1,
        prompt: "Set rollout options",
      }],
    }];
    const { getByText, getAllByText, rerender } = render(
      <MessageList
        blocks={blocks}
        emptyDetail=""
        emptyTitle=""
        pendingUserAction={formAction}
        renderUserAction={(action) => <UserActionPanel action={action} onSubmit={() => undefined} />}
      />,
    );
    expect(getAllByText("Set rollout options")).toHaveLength(1);

    rerender(
      <MessageList
        blocks={blocks}
        emptyDetail=""
        emptyTitle=""
        pendingUserAction={{ ...formAction, state: "resolved" }}
        renderUserAction={(action) => <UserActionPanel action={action} onSubmit={() => undefined} />}
      />,
    );
    expect(getByText("Completed.")).toBeTruthy();
  });

});
