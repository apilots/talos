// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TalosApiError } from "@talos/sdk-core";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { AgentsPage } from "./AgentsPage";

const mocks = vi.hoisted(() => ({
  summary: {} as Record<string, unknown>,
  detail: {} as Record<string, unknown>,
  session: {} as Record<string, unknown>,
  computers: { scope: "test", list: { data: {}, isPending: false } as Record<string, unknown>, nodes: [] as Array<Pick<AppProtocol.NodeInfo, "nodeId" | "available" | "lastHeartbeatAt">> },
  refetch: vi.fn(),
  useSessionQuery: vi.fn(),
  useAgent: vi.fn(),
  useAgents: vi.fn(),
}));

vi.mock("@/features/agents", async () => ({
  avatarStatus: (await import("@/features/agents/agent-status")).avatarStatus,
  AgentAvatar: () => null,
  teamMembers: (entries: AppProtocol.AgentSummary[]) => entries,
  AgentSidebar: ({ setQuery, onSelect, team }: {
    setQuery: (query: string) => void;
    onSelect: (target: AppProtocol.AgentRef) => void;
    team?: AppProtocol.AgentTeam;
  }) => team && <>
    <input aria-label="Search agents" onChange={event => setQuery(event.target.value)} />
    <button onClick={() => onSelect(ref)}>Select member</button>
  </>,
  AgentEditorDialog: () => null,
  AgentDetails: () => null,
  AgentTransferDialog: () => null,
  MoveTeamDialog: () => null,
  TeamCreateDialog: () => null,
  defaultAgentAvatar: { type: "preset", shape: "orbit", color: "ink" },
  agentPath: () => "/agents/computer/reviewer",
  useAgent: (ref: unknown, enabled: boolean) => { mocks.useAgent(ref, enabled); return enabled ? mocks.detail : { data: undefined, error: null }; },
  useAgents: (...args: unknown[]) => {
    mocks.useAgents(...args);
    return { data: args[1] ? [] : [{ agentRef: { agentId: "peer" }, name: "Linus" }] };
  },
  useAgentSummary: () => mocks.summary,
  useAgentProgress: () => ({ status: "idle" }),
  useAgentTeams: () => ({ data: { data: [{ nodeId: "computer", teamId: "alpha" }] } }),
}));
vi.mock("@/features/computers", () => ({ useProductScope: () => "test", useComputers: () => mocks.computers, useComputer: (nodeId: string) => ({ data: mocks.computers.nodes.find(node => node.nodeId === nodeId) }) }));
vi.mock("@/features/chat", async () => ({ isSessionNotFound: (await import("@/features/chat/api")).isSessionNotFound, useSessionQuery: (...args: unknown[]) => { mocks.useSessionQuery(...args); return mocks.session; } }));
vi.mock("@/pages/chat/AgentChatHome", () => ({ AgentChatHome: ({ onStarted }: { onStarted: () => void }) => <button onClick={onStarted}>Send agent message</button> }));
vi.mock("@/pages/chat/ChatSessionPage", () => ({ ChatSessionContent: () => <>
  <div>Bound agent conversation</div>
  <AgentNames.Consumer>{names => <span>{names.get("peer")}</span>}</AgentNames.Consumer>
</> }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: vi.fn() }));

const ref = { nodeId: "computer", agentId: "reviewer" };
const agent: AppProtocol.AgentSummary = {
  activity: null,
  conversationSessionId: null,
  agentRef: ref,
  teamId: "alpha",
  name: "Reviewer",
  enabled: true,
  providerKind: "kernel",
  definitionRevision: 1,
  system: false,
  metadata: null,
  available: true,
};

beforeEach(() => {
  mocks.summary = { data: agent, error: null, isFetching: false };
  mocks.detail = { data: { summary: agent, definition: {} }, error: null };
  mocks.session = { data: undefined, error: null, refetch: mocks.refetch };
  mocks.computers.list = { data: {}, isPending: false };
  mocks.computers.nodes = [{ nodeId: "computer", available: true, lastHeartbeatAt: 1 }];
  Object.defineProperty(window, "matchMedia", { configurable: true, value: () => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }) });
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

function renderPage(cache = new QueryClient(), path = "/agents/computer/reviewer") {
  const page = () => <QueryClientProvider client={cache}><MemoryRouter initialEntries={[path]}><Routes><Route path="/agents" element={<AgentsPage />} /><Route path="/agents/:nodeId/:agentId" element={<AgentsPage />} /></Routes></MemoryRouter></QueryClientProvider>;
  const result = render(page());
  return { ...result, update: () => result.rerender(page()) };
}

it("shows a read-only state when an Agent has no bound conversation Session", () => {
  renderPage();

  expect(screen.getByText("This agent does not have a conversation yet.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Send agent message" })).toBeNull();
});

it("refreshes Agent availability when an observed Computer reconnects", () => {
  const computer = { nodeId: "computer", available: false, lastHeartbeatAt: 1 };
  const otherComputer = { nodeId: "other-computer", available: true, lastHeartbeatAt: 1 };
  mocks.computers.nodes = [computer, otherComputer];
  const cache = new QueryClient();
  const catalogKey = ["talos", "test", "agents", "computer", "reviewer"];
  const summaryKey = ["talos", "test", "agent-summary", ref];
  cache.setQueryData(catalogKey, [agent]);
  cache.setQueryData(summaryKey, agent);
  const page = renderPage(cache);

  mocks.computers.nodes = [otherComputer, { ...computer, lastHeartbeatAt: 2 }];
  page.update();
  expect(cache.getQueryState(catalogKey)?.isInvalidated).toBe(false);
  expect(cache.getQueryState(summaryKey)?.isInvalidated).toBe(false);

  mocks.computers.nodes = [otherComputer, { ...computer, available: true, lastHeartbeatAt: 3 }];
  page.update();
  expect(cache.getQueryState(catalogKey)?.isInvalidated).toBe(true);
  expect(cache.getQueryState(summaryKey)?.isInvalidated).toBe(true);
});

it("keeps the Agent composer mounted and inert while the first message materializes the Session", () => {
  mocks.summary = { data: { ...agent, conversationSessionId: "fixed-session" }, error: null, isFetching: false };
  mocks.session = {
    data: undefined,
    error: new TalosApiError({ code: "resourceNotFound", message: "Not materialized.", localization: null }),
    refetch: mocks.refetch,
  };
  const cache = new QueryClient();
  const catalogKey = ["talos", "test", "agents", "computer", "reviewer"];
  const summaryKey = ["talos", "test", "agent-summary", ref];
  cache.setQueryData(catalogKey, [agent]);
  cache.setQueryData(summaryKey, agent);
  const page = renderPage(cache);
  const send = screen.getByRole("button", { name: "Send agent message" });
  expect(send.closest("[inert]")).toBeNull();
  fireEvent.click(send);
  expect(mocks.refetch).toHaveBeenCalledOnce();
  expect(cache.getQueryState(catalogKey)?.isInvalidated).toBe(true);
  expect(cache.getQueryState(summaryKey)?.isInvalidated).toBe(true);
  mocks.session = { data: undefined, error: null, isPending: true };
  page.update();
  expect(screen.getByRole("button", { name: "Send agent message" })).toBe(send);
  expect(send.closest("[inert]")).toBeTruthy();

  mocks.session = { data: { id: "fixed-session", ...ref, boundAgentId: ref.agentId }, error: null, isPending: false };
  page.update();
  expect(screen.getByText("Bound agent conversation")).toBeTruthy();
});

it("verifies bound Agent identity before accepting a bound conversation", () => {
  mocks.summary = { data: { ...agent, conversationSessionId: "fixed-session" }, error: null, isFetching: false };
  mocks.session = { data: { id: "fixed-session", nodeId: "computer", boundAgentId: "reviewer", providerKind: "kernel" }, error: null };
  renderPage();
  expect(mocks.useSessionQuery).toHaveBeenCalledWith("fixed-session", true);
  expect(screen.getByText("Bound agent conversation")).toBeTruthy();
});

it("loads a disabled Agent definition while its Computer is reachable", () => {
  const disabled = { ...agent, enabled: false, available: false };
  mocks.summary = { data: disabled, error: null, isFetching: false };
  mocks.detail = { data: { summary: disabled, definition: {} }, error: null };
  renderPage();
  fireEvent.click(screen.getByRole("button", { name: "Reviewer" }));
  expect(mocks.useAgent).toHaveBeenCalledWith(ref, true);
  expect(screen.getByRole("button", { name: "Edit agent" })).toHaveProperty("disabled", false);
});

it("keeps the clicked member mounted while its summary loads and drops the hint on a missing member", () => {
  mocks.summary = { isPending: true, isFetching: true };
  const page = renderPage(undefined, "/agents?computerId=computer&teamId=alpha");
  const row = screen.getByRole("button", { name: "Select member" });
  fireEvent.click(row);
  expect(screen.getByRole("button", { name: "Select member" })).toBe(row);
  expect(mocks.useSessionQuery).not.toHaveBeenCalled();
  mocks.summary = { data: null, isPending: false };
  page.update();
  expect(screen.queryByRole("button", { name: "Select member" })).toBeNull();
});

it("scopes a deep link to the addressed Agent even with conflicting Team parameters", () => {
  renderPage(undefined, "/agents/computer/reviewer?computerId=other&teamId=beta");
  expect(mocks.useAgents).toHaveBeenLastCalledWith("computer", "", true, "alpha");
});

it.each([
  ["/agents", "Choose a team", false],
  ["/agents?computerId=computer&teamId=alpha", "Choose an agent", true],
  ["/agents?computerId=other&teamId=alpha", "Choose a team", false],
] as const)("does not auto-open a conversation at %s", (path, prompt, selected) => {
  renderPage(undefined, path);
  expect(screen.getByText(prompt)).toBeTruthy();
  expect(mocks.useSessionQuery).not.toHaveBeenCalled();
  expect(mocks.useAgents).toHaveBeenLastCalledWith(selected ? "computer" : undefined, "", selected, selected ? "alpha" : undefined);
});

it("keeps conversation participant names when sidebar search excludes the peer", () => {
  mocks.summary = { data: { ...agent, conversationSessionId: "fixed-session" } };
  mocks.session = { data: { id: "fixed-session", nodeId: "computer", boundAgentId: "reviewer" } };
  renderPage();
  expect(screen.getByText("Linus")).toBeTruthy();
  fireEvent.change(screen.getByLabelText("Search agents"), { target: { value: "Reviewer" } });
  expect(mocks.useAgents).toHaveBeenCalledWith("computer", "Reviewer", true, "alpha");
  expect(screen.getByText("Linus")).toBeTruthy();
});
