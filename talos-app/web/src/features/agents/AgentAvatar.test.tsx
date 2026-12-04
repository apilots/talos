// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AgentSidebarRow } from "./AgentSidebarRow";
import type { AppProtocol } from "@talos/sdk-core";

afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it("follows the pointer across its containing row and resets when the row is left", () => {
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: false })));
  const agent: AppProtocol.AgentSummary = { activity: { preview: "Latest activity", lastActivityAt: 1_700_000_000 }, conversationSessionId: "session-1", agentRef: { nodeId: "worker-1", agentId: "agent-1" }, name: "Agent name", enabled: true, providerKind: "kernel", definitionRevision: 1, system: false, metadata: null, available: true };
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
