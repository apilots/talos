// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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

const team = { teamId: "alpha", nodeId: "comp-a", name: "Talos", isDefault: true, createdAt: 1, updatedAt: 1 };
const entries = [
  { ...agent("comp-a", "a2", "Linus"), teamId: "alpha", role: "member" },
  { ...agent("comp-b", "b1", "Other computer"), teamId: "alpha", role: "leader" },
  { ...agent("comp-a", "a3", "Other team"), teamId: "beta", role: "leader" },
  { ...agent("comp-a", "a1", "G1"), teamId: "alpha", role: "leader" },
];
const agents = { data: { pages: [{ data: entries, nextCursor: null }] } } as unknown as ReturnType<typeof useAgents>;
vi.mock("./queries", async importOriginal => ({
  ...await importOriginal<typeof import("./queries")>(),
  useAgents: () => agents,
  useAgentTeams: () => ({ data: { data: [team] } }),
}));

function sidebar(selected?: AppProtocol.AgentTeam, available = true) {
  const onTeam = vi.fn();
  const onCreateTeam = vi.fn();
  const onSelect = vi.fn();
  render(<AgentSidebar agents={agents} computers={{ list: {} as never, nodes: [node("comp-a", "Studio Mac", available)] }}
    query="" setQuery={vi.fn()} onSelect={onSelect} onCreate={vi.fn()} team={selected} onTeam={onTeam} onCreateTeam={onCreateTeam} />);
  return { onTeam, onCreateTeam, onSelect };
}

it("lists only Teams, scoped leader and member count before selection", () => {
  const { onTeam, onCreateTeam } = sidebar();
  expect(screen.getByText("My teams")).toBeTruthy();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByRole("button", { name: "New agent" })).toBeNull();
  expect(screen.queryByText("Linus")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /Talos.*G1 Leader.*2 members/ }));
  expect(onTeam).toHaveBeenCalledWith(team);
  fireEvent.click(screen.getByRole("button", { name: "New team" }));
  expect(onCreateTeam).toHaveBeenCalledWith("comp-a");
});

it("shows only members of the addressed Team and Computer with the Leader first", () => {
  const { onTeam, onSelect } = sidebar(team);
  expect(screen.getAllByRole("heading").map(item => item.textContent)).toEqual(["Talos", "Leader", "Team members"]);
  expect(screen.queryByText(/Other/)).toBeNull();
  expect(screen.queryByRole("button", { name: "New team" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /Linus/ }));
  expect(onSelect).toHaveBeenCalledWith(entries[0].agentRef);
  fireEvent.click(screen.getByRole("button", { name: "Back to teams" }));
  expect(onTeam).toHaveBeenCalledWith();
});


it("shows every cached member as offline when the team computer disconnects", () => {
  sidebar(team, false);
  expect(screen.getAllByRole("status", { name: "Unavailable" })).toHaveLength(2);
});
