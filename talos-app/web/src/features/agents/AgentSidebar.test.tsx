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

it("renders the Team picker, create team button, and Leader badge", () => {
  const leaderAgent: AppProtocol.AgentSummary = {
    ...agent("comp-a", "a1", "Alpha"),
    teamId: "team-1",
    role: "leader",
  };
  const memberAgent: AppProtocol.AgentSummary = {
    ...agent("comp-a", "a2", "Beta"),
    teamId: "team-1",
    role: "member",
  };
  const page = {
    data: [leaderAgent, memberAgent],
    nextCursor: null,
  };
  const onCreateTeam = vi.fn();

  render(
    <AgentSidebar
      agents={{ data: { pages: [page], pageParams: [undefined] }, isPending: false, error: null, hasNextPage: false, isFetchingNextPage: false, fetchNextPage: vi.fn() } as unknown as ReturnType<typeof useAgents>}
      computers={{
        localId: "comp-a",
        runtime: undefined,
        list: { hasNextPage: false, isFetchingNextPage: false, fetchNextPage: vi.fn() } as never,
        nodes: [node("comp-a", "Studio Mac", true)],
      }}
      filter="comp-a"
      setFilter={vi.fn()}
      query=""
      setQuery={vi.fn()}
      onSelect={vi.fn()}
      onCreate={vi.fn()}
      teams={[{ teamId: "team-1", nodeId: "comp-a", name: "Talos", isDefault: true, createdAt: 1, updatedAt: 1 }]}
      teamId="team-1"
      setTeamId={vi.fn()}
      onCreateTeam={onCreateTeam}
    />,
  );

  expect(screen.getByRole("combobox", { name: "Filter agents by team" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "New team" })).toBeTruthy();
  expect(screen.getAllByText("Leader")).toHaveLength(1);
});
