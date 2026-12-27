// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { AgentSidebarRow } from "./AgentSidebarRow";
import { deriveAgentActivityStatus } from "./agent-status";
import type { AppProtocol } from "@talos/sdk-core";

afterEach(() => {
  cleanup();
  useAppStore.setState({ streams: {} });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("follows the pointer across its containing row and resets when the row is left", () => {
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: false })));
  const agent: AppProtocol.AgentSummary = { activity: { lastActivityAt: 1_700_000_000 }, conversationSessionId: "session-1", agentRef: { nodeId: "computer-1", agentId: "agent-1" }, name: "Agent name", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true };
  const { container } = render(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  const interaction = screen.getByRole("button");
  const avatar = container.querySelector<HTMLElement>(".agent-avatar")!;
  vi.spyOn(interaction, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 240, 64));
  vi.spyOn(avatar, "getBoundingClientRect").mockReturnValue(new DOMRect(12, 14, 36, 36));
  fireEvent(screen.getByText("Agent name"), new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: 20 }));
  const gaze = avatar.style.getPropertyValue("--gaze-x");
  expect(gaze).not.toBe("");
  fireEvent(screen.getByRole("time"), new MouseEvent("pointermove", { bubbles: true, clientX: 220, clientY: 45 }));
  expect(avatar.style.getPropertyValue("--gaze-x")).not.toBe(gaze);
  fireEvent(interaction, new MouseEvent("pointerleave"));
  expect(avatar.getAttribute("style")).toBeNull();
});

it("renders accessible thinking, working, and waiting avatar status from live stream state", () => {
  const agent: AppProtocol.AgentSummary = { activity: null, conversationSessionId: "session-1", agentRef: { nodeId: "computer-1", agentId: "agent-1" }, name: "Agent name", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true };
  const view = render(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  expect(screen.queryByRole("status")).toBeNull();

  useAppStore.setState({
    streams: {
      "session-1": { isStreaming: true, connectionState: "awaiting", blocks: [] },
    },
  });
  view.rerender(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  expect(screen.getByRole("status", { name: "Thinking" }).getAttribute("data-status")).toBe("thinking");

  useAppStore.setState({
    streams: {
      "session-1": {
        isStreaming: true,
        blocks: [{
          id: "t1",
          kind: "timeline",
          live: true,
          items: [{ itemId: "tool-1", kind: "tool_call", phase: "acting", status: "running", callId: "c1", toolName: "Read", arguments: {}, progress: [], startedAtMs: 10 }],
        }],
      },
    },
  });
  view.rerender(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  expect(screen.getByRole("status", { name: "Working" }).getAttribute("data-status")).toBe("working");

  useAppStore.setState({
    streams: {
      "session-1": {
        isStreaming: true,
        blocks: [],
        pendingUserAction: {
          actionId: "a1",
          turnId: "turn-1",
          state: "pending",
          action: { type: "askUser", prompt: "Confirm?", options: [] },
        } as never,
      },
    },
  });
  view.rerender(<AgentSidebarRow agent={agent} active={false} onSelect={vi.fn()} />);
  expect(screen.getByRole("status", { name: "Waiting for your reply" }).getAttribute("data-status")).toBe("waiting");
});

it("prioritizes waiting over thinking, working, and idle", () => {
  expect(deriveAgentActivityStatus({
    stream: { isStreaming: true, blocks: [], pendingUserAction: { actionId: "a1", turnId: "t1", state: "pending" } as never },
    hasActiveWork: true,
  })).toBe("waiting");
  expect(deriveAgentActivityStatus({
    stream: { isStreaming: true, blocks: [] },
    hasActiveWork: true,
  })).toBe("thinking");
  expect(deriveAgentActivityStatus({ hasActiveWork: true })).toBe("working");
  expect(deriveAgentActivityStatus({})).toBe("idle");
});
