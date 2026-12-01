// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { PendingUserAction } from "@talos/sdk-core";
import { afterEach, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { UserActionPanel } from "./UserActionPanel";

afterEach(cleanup);

function action(): PendingUserAction {
  return {
    externalScope: null, actionId: "permission", callId: "call", state: "pending",
    params: { type: "externalPermission", params: {
      title: "Run the build", description: "The external Agent needs approval.",
      scope: { type: "session", sessionId: "session", toolCallId: "call" },
      subject: { type: "command", command: "pnpm build", cwd: "/workspace", toolCallId: "call", terminalId: "terminal" },
      options: [
        { id: "once", label: "Approve this build", kind: "allowOnce" },
        { id: "always", label: "Approve future builds", kind: "allowAlways" },
        { id: "reject", label: "Reject this build", kind: "rejectOnce" },
        { id: "never", label: "Reject future builds", kind: "rejectAlways" },
        { id: "opaque", label: "Agent policy", kind: "unknown" },
      ],
    } },
  };
}

it("shows the permission scope and option semantics without accepting free text", () => {
  const onSubmit = vi.fn();
  const { container } = render(<UserActionPanel action={action()} onSubmit={onSubmit} />);
  expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  expect(screen.getByText("pnpm build")).toBeInTheDocument();
  expect(screen.getByText("/workspace")).toBeInTheDocument();
  expect(screen.getAllByText("Tool call call")).toHaveLength(2);
  expect(screen.getByText("Terminal terminal")).toBeInTheDocument();
  expect(container.textContent).toBe("External Agent permissionRun the buildThe external Agent needs approval.Session sessionTool call callRequested scope/workspacepnpm buildTool call callTerminal terminalApprove this buildAllow this timeApprove future buildsAlways allow this scopeReject this buildReject this timeReject future buildsAlways reject this scopeAgent policyAgent-defined optionCancel permission request");
  for (const [label, id] of [["Approve this build", "once"], ["Approve future builds", "always"], ["Reject this build", "reject"], ["Reject future builds", "never"], ["Agent policy", "opaque"]]) {
    fireEvent.click(screen.getByRole("button", { name: new RegExp(label) }));
    expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalPermission", response: { type: "selectedOption", optionId: id } });
  }
});

it("provides an explicit permission cancellation response", () => {
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action()} onSubmit={onSubmit} />);
  fireEvent.click(screen.getByRole("button", { name: "Cancel permission request" }));

  expect(onSubmit).toHaveBeenCalledWith({ type: "externalPermission", response: { type: "cancelled" } });
});

it("disables every permission decision once the response is being resumed", () => {
  const pending = action();
  pending.state = "resuming";
  render(<UserActionPanel action={pending} onSubmit={vi.fn()} />);

  expect(screen.getAllByRole("button").every(button => button.hasAttribute("disabled"))).toBe(true);
});
