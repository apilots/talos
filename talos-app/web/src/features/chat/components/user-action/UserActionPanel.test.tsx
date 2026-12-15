// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { UserActionPanel } from "./UserActionPanel";

describe("UserActionPanel", () => {
  afterEach(cleanup);

  it("submits a server option via panel-scoped shortcuts or a free-form question answer", () => {
    const onSubmit = vi.fn();
    const { container } = render(
      <div>
        <button type="button">Outside trigger</button>
        <UserActionPanel
          action={{
            actionId: "action-1",
            callId: "call-1",
            state: "pending",
            params: {
              type: "question",
              params: {
                header: "Release",
                question: "How should this proceed?",
                options: [
                  { id: "now", label: "Release now", description: "Publish immediately." },
                ],
              },
            },
          }}
          onSubmit={onSubmit}
        />
      </div>,
    );

    fireEvent.click(screen.getByRole("button", { name: /release now/i }));
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "question",
      response: { type: "selectedOption", optionId: "now" },
    });

    onSubmit.mockClear();
    fireEvent.keyDown(window, { key: "a" });
    fireEvent.keyDown(screen.getByRole("button", { name: "Outside trigger" }), { key: "a" });
    expect(onSubmit).not.toHaveBeenCalled();

    const questionSection = container.querySelector('[data-user-action="question"]')!;
    fireEvent.keyDown(questionSection, { key: "a" });
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "question",
      response: { type: "selectedOption", optionId: "now" },
    });

    onSubmit.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "Other" }));
    const otherInput = screen.getByRole("textbox", { name: "Other" });
    fireEvent.keyDown(otherInput, { key: "a" });
    expect(onSubmit).not.toHaveBeenCalled();
    fireEvent.change(otherInput, {
      target: { value: "Wait until tomorrow" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Submit response" }));
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "question",
      response: { type: "freeForm", text: "Wait until tomorrow" },
    });
  });

  it("renders and submits only the approval decisions supplied by the server", () => {
    const onSubmit = vi.fn();
    render(
      <UserActionPanel
        action={{
          actionId: "action-2",
          callId: "call-2",
          state: "pending",
          params: {
            type: "sandboxApproval",
            params: {
              toolName: "Bash",
              reason: "riskyCommand",
              presentation: { type: "command", command: "rm output.txt", cwd: "/workspace" },
              availableDecisions: ["allowOnce", "deny", "cancel"],
            },
          },
        }}
        onSubmit={onSubmit}
      />,
    );

    expect(screen.queryByRole("textbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
    expect(onSubmit).toHaveBeenCalledWith({
      type: "sandboxApproval",
      response: "allowOnce",
    });
  });

  it("submits the native permission option identity and cancellation without a question answer", () => {
    const onSubmit = vi.fn();
    render(<UserActionPanel action={{
      actionId: "native-permission", callId: "native-call", state: "pending",
      params: { type: "externalPermission", params: {
        title: "Run command", description: "Approve the native request", subject: {
          type: "command", command: "git status", cwd: "/workspace", toolCallId: "native-call", terminalId: null,
        },
        options: [{ id: "native/allow-always:42", label: "Allow for this Session", kind: "allowAlways" }],
      } },
    }} onSubmit={onSubmit} />);
    expect(screen.getByText("git status")).toBeTruthy();
    expect(screen.queryByRole("textbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Allow for this Session" }));
    expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalPermission", response: {
      type: "selectedOption", optionId: "native/allow-always:42",
    } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalPermission", response: { type: "cancelled" } });
  });

  it("dispatches form actions and disables controls in finished states", () => {
    const onSubmit = vi.fn();
    const formParams = {
      type: "form" as const,
      params: {
        title: "Confirm Release",
        description: null,
        fields: [
          {
            name: "tag",
            label: "Release Tag",
            description: null,
            required: true,
            kind: { type: "text" as const, minLength: null, maxLength: null, format: null, default: "v1.0.0" },
          },
        ],
      },
    };
    const { rerender } = render(
      <UserActionPanel
        action={{ actionId: "form-1", callId: "call-form", state: "pending", params: formParams }}
        onSubmit={onSubmit}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Submit" }));
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "form",
      response: { type: "submitted", values: { tag: { type: "text", value: "v1.0.0" } } },
    });

    rerender(
      <UserActionPanel
        action={{ actionId: "form-1", callId: "call-form", state: "cancelled", params: formParams }}
        onSubmit={onSubmit}
      />,
    );
    expect(screen.getByText("Cancelled.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Submit" }).hasAttribute("disabled")).toBe(true);
  });
});
