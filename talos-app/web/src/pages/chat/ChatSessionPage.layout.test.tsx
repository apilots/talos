// @vitest-environment jsdom

import { cleanup, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";

import "@/shared/i18n/setup";
import { renderWithQueryClient as render } from "@/shared/test/query-wrapper";
import { ChatSessionContent } from "./ChatSessionPage";
import { resetChatSessionPageMocks } from "./ChatSessionPage.test-support";

vi.mock("@/features/automation/useSessionAutomation", () => ({
  useSessionAutomation: () => ({ tasks: [], commands: [], execute: vi.fn(), refresh: vi.fn(), command: vi.fn(), setEditing: vi.fn(), pending: false }),
}));

vi.mock("@/features/chat", async (importOriginal) => {
  const support = await import("./ChatSessionPage.test-support");
  return support.createChatFeatureMock(importOriginal);
});
vi.mock("@/shared/store/app-store", async () => {
  const support = await import("./ChatSessionPage.test-support");
  return support.createAppStoreMock();
});
vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
    fs: { gitWorktree: vi.fn() },
    skills: { list: vi.fn().mockResolvedValue({ data: [] }) },
    files: { list: vi.fn().mockResolvedValue({ data: [], nextCursor: null }) },
  }),
}));
vi.mock("@/features/computers", () => ({
  useLocalComputer: () => ({}),
  TaloConsole: () => null,
  useManagedWorkerStatus: () => ({ status: { data: {} } }),
  useComputers: () => ({ selectedId: "embedded", select: vi.fn() }),
  useProductScope: () => "test-scope",
  useComputer: () => ({ data: { available: true } }),
}));

describe("ChatSessionContent layout alignment", () => {
  beforeEach(() => {
    Element.prototype.scrollIntoView = vi.fn();
    resetChatSessionPageMocks();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it.each([
    ["Agent conversation", { nodeId: "embedded", agentId: "reviewer" }],
    ["standard conversation", undefined],
  ])("aligns the %s composer container horizontally with the timeline", (_label, agentRef) => {
    const { container } = render(
      <MemoryRouter initialEntries={["/agents/embedded/reviewer"]}>
        <ChatSessionContent agentRef={agentRef} sessionId="sess-1" />
      </MemoryRouter>,
    );
    const timelinePanel = container.querySelector("#session-panel-conversation");
    const timelineContent = container.querySelector("[data-history-viewport] > div");
    const composerSlot = screen.getByTestId("chat-composer").parentElement;
    expect(timelinePanel?.className).toContain("pl-5 sm:px-5");
    expect(composerSlot?.parentElement?.className).toContain("pl-5 sm:px-5");
    expect(timelineContent?.className).toContain("max-w-[920px]");
    expect(timelineContent?.className).toContain("px-4");
    expect(timelineContent?.className).toContain("sm:px-7");
    expect(composerSlot?.className).toContain("max-w-[920px]");
    expect(composerSlot?.className).toContain("px-4");
    expect(composerSlot?.className).toContain("sm:px-7");
  });
});
