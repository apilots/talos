// @vitest-environment jsdom

import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import type { ChatTimelineItem } from "@/shared/types/ui";
import { UserActionPanel } from "@/features/chat/components/user-action/UserActionPanel";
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

});


describe("live approvals", () => {
  afterEach(cleanup);

  it("keeps each live approval actionable when process details are collapsed", () => {
    const submit = vi.fn();
    const actions = ["first", "second"].map((actionId): ChatTimelineItem => ({
      itemId: actionId,
      kind: "user_action",
      phase: "acting",
      status: "running",
      text: "",
      startedAtMs: 1,
      action: {
        actionId,
        callId: actionId,
        state: "pending",
        params: {
          type: "sandboxApproval",
          params: {
            toolName: actionId,
            reason: "networkAccess",
            presentation: { type: "network", scope: `${actionId}.test` },
            availableDecisions: ["allowOnce"],
          },
        },
      },
    }));
    const view = render(
      <MessageList
        blocks={[{
          id: "live-actions",
          kind: "timeline",
          live: true,
          items: [{
            itemId: "progress", kind: "assistant_text", phase: "commentary",
            status: "completed", text: "Checking", startedAtMs: 1,
          }, ...actions],
        }]}
        emptyDetail=""
        emptyTitle=""
        renderUserAction={(action) => (
          <UserActionPanel
            action={action}
            onSubmit={(response) => { submit(action.actionId, response); }}
          />
        )}
      />,
    );
    fireEvent.click(view.getByRole("button", { expanded: true }));
    expect(view.getByRole("button", { expanded: false })).toBeTruthy();
    const approvals = view.getAllByRole("button", { name: "Allow once" });
    expect(approvals).toHaveLength(2);
    fireEvent.click(approvals[1]);
    expect(submit).toHaveBeenCalledWith("second", {
      type: "sandboxApproval", response: "allowOnce",
    });
  });
});
