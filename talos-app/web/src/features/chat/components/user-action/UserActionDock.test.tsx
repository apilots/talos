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
    const onSubmit = vi.fn();
    const first = makeQuestion("act-1", "First question?");
    const second = makeQuestion("act-2", "Second question?");
    const { container, rerender } = render(<UserActionDock action={first} onSubmit={onSubmit} />);

    expect(container.querySelector('[data-user-action-dock="question"]')).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Collapse" }));
    expect(screen.getByText("Waiting for response")).toBeTruthy();
    const questionSection = container.querySelector('[data-user-action="question"]')!;
    expect(questionSection.parentElement?.className).toContain("hidden");

    // Global or collapsed shortcuts must never submit while hidden.
    fireEvent.keyDown(window, { key: "a" });
    expect(onSubmit).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Expand" }));
    expect(questionSection.parentElement?.className ?? "").not.toContain("hidden");

    fireEvent.click(screen.getByRole("button", { name: "Collapse" }));
    rerender(<UserActionDock action={second} onSubmit={onSubmit} />);
    expect(screen.getByText("Second question?")).toBeTruthy();
    expect(
      container.querySelector('[data-user-action="question"]')?.parentElement?.className ?? "",
    ).not.toContain("hidden");
  });

  it("preserves form drafts across collapse/expand and same-action params refreshes", () => {
    const makeFormAction = (actionId: string, defaultNote: string | null): PendingUserAction => ({
      actionId,
      callId: `call-${actionId}`,
      state: "pending",
      params: {
        type: "form",
        params: {
          title: "Review Input",
          description: null,
          fields: [
            {
              name: "note",
              label: "Release Note",
              description: null,
              required: true,
              kind: { type: "text", minLength: null, maxLength: null, format: null, default: defaultNote },
            },
          ],
        },
      },
    });

    const onSubmit = vi.fn();
    const { rerender } = render(
      <UserActionDock action={makeFormAction("form-1", null)} onSubmit={onSubmit} />,
    );

    const input = screen.getByLabelText<HTMLInputElement>(/Release Note/);
    fireEvent.change(input, { target: { value: "review draft" } });
    expect(input.value).toBe("review draft");

    fireEvent.click(screen.getByRole("button", { name: "Collapse" }));
    expect(screen.getByText("Waiting for response")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Expand" }));
    expect(screen.getByLabelText<HTMLInputElement>(/Release Note/).value).toBe("review draft");

    // Re-rendering with the same actionId but a fresh params object keeps the typed draft.
    rerender(<UserActionDock action={makeFormAction("form-1", null)} onSubmit={onSubmit} />);
    expect(screen.getByLabelText<HTMLInputElement>(/Release Note/).value).toBe("review draft");

    // Switching to a new actionId resets the draft cleanly.
    rerender(<UserActionDock action={makeFormAction("form-2", "fresh")} onSubmit={onSubmit} />);
    expect(screen.getByLabelText<HTMLInputElement>(/Release Note/).value).toBe("fresh");
  });
});
