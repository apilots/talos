// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ExternalFormParams, PendingUserAction } from "@talos/sdk-core";
import { afterEach, expect, it, vi } from "vitest";

import "@/shared/i18n/setup";
import { UserActionPanel } from "./UserActionPanel";

afterEach(cleanup);

function form(): ExternalFormParams {
  return { title: "Build settings", message: "Supply build settings.", description: null,
    scope: { type: "session", sessionId: "session", toolCallId: "tool" }, fields: [
      { name: "name", title: "Name", description: null, required: true, kind: { type: "string", default: "Ada", minLength: 1, maxLength: 3, format: null, enumValues: null, oneOf: null } },
      { name: "count", title: "Count", description: null, required: true, kind: { type: "integer", default: "2", minimum: "0", maximum: "10" } },
      { name: "ratio", title: "Ratio", description: null, required: true, kind: { type: "number", default: 1.5, minimum: 0, maximum: 2 } },
      { name: "enabled", title: "Enabled", description: null, required: true, kind: { type: "boolean", default: false } },
      { name: "targets", title: "Targets", description: null, required: true, kind: { type: "multiSelect", default: ["a"], minItems: 1, maxItems: 2,
        options: [{ value: "a", title: "Target A", description: null }, { value: "b", title: "Target B", description: null }] } },
      { name: "mode", title: "Mode", description: null, required: true, kind: { type: "string", default: "safe", minLength: null, maxLength: null, format: null, enumValues: null,
        oneOf: [{ value: "safe", title: "Safe mode", description: null }, { value: "fast", title: "Fast mode", description: null }] } },
      { name: "optional", title: "Optional note", description: null, required: false, kind: { type: "string", default: null, minLength: null, maxLength: null, format: null, enumValues: null, oneOf: null } },
    ] };
}

function action(params: PendingUserAction["params"]): PendingUserAction {
  return { externalScope: null, actionId: "interaction", callId: "call", state: "pending", params };
}

it("submits typed primitive and choice values while preserving false, decimals and Unicode scalar length", async () => {
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action({ type: "externalForm", params: form() })} onSubmit={onSubmit} />);
  fireEvent.change(screen.getByRole("textbox", { name: /Name/ }), { target: { value: "😀😀" } });
  await userEvent.selectOptions(screen.getByRole("combobox", { name: /Mode/ }), "1");
  fireEvent.click(screen.getByRole("button", { name: "Submit form" }));

  expect(onSubmit).toHaveBeenCalledWith({ type: "externalForm", response: { type: "accept", content: {
    name: { type: "string", value: "😀😀" }, count: { type: "integer", value: "2" }, ratio: { type: "number", value: 1.5 },
    enabled: { type: "boolean", value: false }, targets: { type: "multiSelect", value: ["a"] }, mode: { type: "string", value: "fast" },
  } } });
});

it("enforces integer and multi-selection constraints before sending a response", async () => {
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action({ type: "externalForm", params: form() })} onSubmit={onSubmit} />);
  fireEvent.change(screen.getByRole("textbox", { name: /Count/ }), { target: { value: "2.5" } });
  fireEvent.click(screen.getByRole("button", { name: "Submit form" }));
  expect(onSubmit).not.toHaveBeenCalled();
  fireEvent.change(screen.getByRole("textbox", { name: /Count/ }), { target: { value: "2" } });
  await userEvent.deselectOptions(screen.getByRole("listbox", { name: "Targets" }), "a");
  fireEvent.click(screen.getByRole("button", { name: "Submit form" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Check the value and constraints for Targets.");
  expect(onSubmit).not.toHaveBeenCalled();
});

it("provides distinct form decline and cancellation responses", () => {
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action({ type: "externalForm", params: form() })} onSubmit={onSubmit} />);
  fireEvent.click(screen.getByRole("button", { name: "Decline request" }));
  expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalForm", response: { type: "decline" } });
  fireEvent.click(screen.getByRole("button", { name: "Cancel request" }));
  expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalForm", response: { type: "cancelled" } });
});

it("preserves a full-width signed integer as a decimal string", () => {
  const params = form();
  params.fields = [{ name: "count", title: "Count", description: null, required: true,
    kind: { type: "integer", default: "9223372036854775807", minimum: "-9223372036854775808", maximum: "9223372036854775807" } }];
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action({ type: "externalForm", params })} onSubmit={onSubmit} />);
  fireEvent.click(screen.getByRole("button", { name: "Submit form" }));

  expect(onSubmit).toHaveBeenCalledWith({ type: "externalForm", response: { type: "accept", content: {
    count: { type: "integer", value: "9223372036854775807" },
  } } });
});

it("keeps URL consent separate from opening the page or completing the interaction", () => {
  const open = vi.spyOn(window, "open");
  const onSubmit = vi.fn();
  render(<UserActionPanel action={action({ type: "externalUrl", params: {
    message: "Connect the account", url: "https://example.invalid/authorize", elicitationId: "url-request",
    scope: { type: "operation", operationId: "operation" },
  } })} onSubmit={onSubmit} />);
  expect(screen.getByRole("link", { name: "https://example.invalid/authorize" })).toHaveAttribute("href", "https://example.invalid/authorize");
  expect(screen.getByText("Operation operation")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Agree to continue" }));
  expect(onSubmit).toHaveBeenLastCalledWith({ type: "externalUrl", response: { type: "accept" } });
  expect(open).not.toHaveBeenCalled();
  expect(screen.getByText(/does not confirm completion/)).toBeInTheDocument();
  open.mockRestore();
});

it("shows the native external scope and submits an exact external tool result", () => {
  const request = action({ type: "dynamicToolResult", params: { toolName: "Host operation" } });
  request.externalScope = { type: "session", sessionId: "native-child", toolCallId: "native-call" };
  const onSubmit = vi.fn();
  render(<UserActionPanel action={request} onSubmit={onSubmit} />);
  expect(screen.getByText("Session native-child")).toBeInTheDocument();
  expect(screen.getByText("Tool call native-call")).toBeInTheDocument();
  fireEvent.change(screen.getByRole("textbox", { name: "Tool output" }), { target: { value: "Exact tool result" } });
  fireEvent.click(screen.getByRole("button", { name: "Submit failed result" }));

  expect(onSubmit).toHaveBeenCalledWith({ type: "dynamicToolResult", response: { output: "Exact tool result", success: false } });
});
