// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import type { PendingUserAction } from "@talos/sdk-browser";

import { UserActionPanel } from "./UserActionPanel";

describe("UserActionPanel", () => {
  afterEach(cleanup);

  it("submits a server option or a free-form question answer", () => {
    const onSubmit = vi.fn();
    render(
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
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /release now/i }));
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "question",
      response: { type: "selectedOption", optionId: "now" },
    });

    fireEvent.click(screen.getByRole("button", { name: "Other" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Other" }), {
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
});


it("submits native option IDs and cancellation while preserving permission meaning", () => {
  const onSubmit = vi.fn();
  const options = [
    { id: "native:1", label: "Build once", kind: "allowOnce" },
    { id: "native:2", label: "Remember project", kind: "allowAlways" },
    { id: "native:3", label: "Skip build", kind: "rejectOnce" },
    { id: "native:4", label: "Never build", kind: "rejectAlways" },
    { id: "native:5", label: "Custom policy", kind: "unknown" },
  ] as const;
  const action: PendingUserAction = {
    actionId: "native-action", callId: "native-call", state: "pending",
    params: { type: "externalPermission", params: {
      nativeSessionId: "native-session", title: "Run build", description: "Build project",
      subject: { type: "command", command: "cargo build", cwd: "/workspace", toolCallId: "tool-4", terminalId: "terminal-2" },
      options: [...options],
    } },
  };
  const { rerender } = render(<UserActionPanel action={action} onSubmit={onSubmit} />);
  expect(screen.getByText("cargo build")).toBeTruthy();
  for (const option of options) {
    fireEvent.click(screen.getByRole("button", { name: new RegExp(option.label) }));
    expect(onSubmit).toHaveBeenLastCalledWith({
      type: "externalPermission", response: { type: "selectedOption", optionId: option.id },
    });
  }
  fireEvent.click(screen.getByRole("button", { name: "Cancel permission request" }));
  expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalPermission", response: { type: "cancelled" } });
  rerender(<UserActionPanel action={{ ...action, state: "responseAccepted" }} onSubmit={onSubmit} />);
  for (const button of screen.getAllByRole("button")) {
    expect((button as HTMLButtonElement).disabled).toBe(true);
  }
  cleanup();
});
