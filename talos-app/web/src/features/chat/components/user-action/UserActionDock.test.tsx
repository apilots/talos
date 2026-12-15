// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { PendingUserAction } from "@talos/sdk-browser";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { UserActionDock } from "./UserActionDock";

function makeQuestion(actionId: string, question: string): PendingUserAction {
  return {
    actionId,
    callId: `call-${actionId}`,
    state: "pending",
    params: {
      type: "question",
      params: {
        header: "Next step",
        question,
        options: [{ id: "yes", label: "Proceed", description: "Continue running" }],
      },
    },
  };
}

describe("UserActionDock", () => {
  afterEach(cleanup);

  it("omits empty or internal dynamicToolResult actions", () => {
    const { container, rerender } = render(<UserActionDock onSubmit={vi.fn()} />);
    expect(container.firstChild).toBeNull();

    rerender(
      <UserActionDock
        action={{
          actionId: "dyn-1",
          callId: "call-1",
          state: "pending",
          params: { type: "dynamicToolResult", params: { toolName: "Read" } },
        }}
        onSubmit={vi.fn()}
      />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("collapses and expands independently and resets when actionId changes", () => {
    const first = makeQuestion("act-1", "First question?");
    const second = makeQuestion("act-2", "Second question?");
    const { container, rerender } = render(<UserActionDock action={first} onSubmit={vi.fn()} />);

    expect(container.querySelector('[data-user-action-dock="question"]')).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Collapse" }));
    expect(screen.getByText("Waiting for response")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Proceed/ })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Expand" }));
    expect(screen.getByRole("button", { name: /Proceed/ })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Collapse" }));
    rerender(<UserActionDock action={second} onSubmit={vi.fn()} />);
    expect(screen.getByText("Second question?")).toBeTruthy();
    expect(screen.getByRole("button", { name: /Proceed/ })).toBeTruthy();
  });
});
