// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { TalosApiError } from "@talos/sdk-core";
import type { AppProtocol } from "@talos/sdk-core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { AgentsPage } from "./AgentsPage";

const mocks = vi.hoisted(() => ({
  summary: {} as Record<string, unknown>,
  detail: {} as Record<string, unknown>,
  session: {} as Record<string, unknown>,
  refetch: vi.fn(),
}));

vi.mock("@/features/agents", () => ({
  AgentAvatar: () => null,
  AgentSidebar: () => null,
  AgentEditorDialog: () => null,
  AgentDetails: () => null,
  defaultAgentAvatar: { type: "preset", shape: "orbit", color: "ink" },
  agentPath: () => "/agents/worker/reviewer",
  useAgent: () => mocks.detail,
  useAgents: () => ({ data: undefined }),
  useAgentSummary: () => mocks.summary,
}));
vi.mock("@/features/computers", () => ({ useProductScope: () => "test" }));
vi.mock("@/features/chat", () => ({ useSessionQuery: () => mocks.session }));
vi.mock("@/pages/chat/AgentChatHome", () => ({ AgentChatHome: ({ onStarted }: { onStarted: () => void }) => <button onClick={onStarted}>Send agent message</button> }));
vi.mock("@/pages/chat/ChatSessionPage", () => ({ ChatSessionContent: () => <div>Bound agent conversation</div> }));
vi.mock("@/shared/api/client", () => ({ getTalosClient: vi.fn() }));

const ref = { nodeId: "worker", agentId: "reviewer" };
const agent: AppProtocol.AgentSummary = {
  activity: null,
  conversationSessionId: null,
  agentRef: ref,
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
  Object.defineProperty(window, "matchMedia", { configurable: true, value: () => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }) });
});
afterEach(() => { cleanup(); vi.clearAllMocks(); });

function renderPage() {
  return render(<MemoryRouter initialEntries={["/agents/worker/reviewer"]}><Routes><Route path="/agents/:nodeId/:agentId" element={<AgentsPage />} /></Routes></MemoryRouter>);
}

it("shows a read-only state when an Agent has no bound conversation Session", () => {
  renderPage();

  expect(screen.getByText("This agent does not have a conversation yet.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Send agent message" })).toBeNull();
});

it("keeps sending available for an already-bound Session that has not been created yet", () => {
  mocks.summary = { data: { ...agent, conversationSessionId: "fixed-session" }, error: null, isFetching: false };
  mocks.session = {
    data: undefined,
    error: new TalosApiError({ code: "resourceNotFound", message: "Not materialized.", localization: null }),
    refetch: mocks.refetch,
  };
  renderPage();

  fireEvent.click(screen.getByRole("button", { name: "Send agent message" }));
  expect(mocks.refetch).toHaveBeenCalledOnce();
  expect(screen.queryByText("This agent does not have a conversation yet.")).toBeNull();
});
