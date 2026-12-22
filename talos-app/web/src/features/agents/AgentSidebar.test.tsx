// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/react";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, expect, it, vi } from "vitest";
import { AgentSidebar } from "./AgentSidebar";
import type { useAgents } from "./queries";

afterEach(() => {
  cleanup();
});

const node = (nodeId: string, displayName: string, available: boolean): AppProtocol.NodeInfo => ({
  nodeId,
  displayName,
  mode: "remote",
  endpoint: null,
  status: "enabled",
  health: available ? "healthy" : "unknown",
  leaseExpiresAt: null,
  lastHeartbeatAt: null,
  createdAt: 0,
  updatedAt: 0,
  ownerUserId: "u1",
  available,
  credentialExpiresAt: null,
  systemInfo: null,
});

const agent = (nodeId: string, agentId: string, name: string): AppProtocol.AgentSummary => ({
  agentRef: { nodeId, agentId },
  activity: { lastActivityAt: 1_700_000_000 },
  conversationSessionId: `s-${agentId}`,
  name,
  enabled: true,
  providerKind: "kernel",
  definitionRevision: 1,
  system: false,
  metadata: null,
  available: true,
});

it("displays agent@computer qualified names and unavailableComputers in All Computers view", () => {
  const page = {
    data: [agent("comp-a", "a1", "Researcher"), agent("comp-b", "b1", "Researcher")],
    nextCursor: null,
    aggregated: true,
    unavailableComputers: [
      { computerId: "comp-off", computerName: "Offline Laptop", reason: "offline" as const },
      { computerId: "comp-err", computerName: "Lab Mini", reason: "unreachable" as const, error: "timeout" },
    ],
  };

  render(
    <AgentSidebar
      agents={{ data: { pages: [page], pageParams: [undefined] }, isPending: false, error: null, hasNextPage: false, isFetchingNextPage: false, fetchNextPage: vi.fn() } as unknown as ReturnType<typeof useAgents>}
      computers={{
        localId: undefined,
        runtime: undefined,
        list: { hasNextPage: false, isFetchingNextPage: false, fetchNextPage: vi.fn() } as never,
        nodes: [node("comp-a", "Studio Mac", true), node("comp-b", "Cloud Box", true), node("comp-off", "Offline Laptop", false)],
      }}
      filter="all"
      setFilter={vi.fn()}
      query=""
      setQuery={vi.fn()}
      onSelect={vi.fn()}
      onCreate={vi.fn()}
    />,
  );

  expect(screen.getByText("Researcher@Studio Mac")).toBeTruthy();
  expect(screen.getByText("Researcher@Cloud Box")).toBeTruthy();
  const status = screen.getByRole("status");
  expect(status.textContent).toContain("Unavailable computers (2)");
  expect(status.textContent).toContain("Offline Laptop (Offline)");
  expect(status.textContent).toContain("Lab Mini (Unreachable)");
});
