// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { type AppProtocol } from "@talos/sdk-core";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { chatKeys } from "@/features/chat";
import { getConnectionSettings } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { DelegatedActions } from "./DelegatedActions";
import { useAgentProgress } from "./agent-status";
import { AgentDetails } from "./AgentDetails";

const api = vi.hoisted(() => ({
  turns: { input: vi.fn() },
  sessions: { history: vi.fn(), get: vi.fn(), activity: vi.fn(), activeTurn: vi.fn(), cancel: vi.fn() },
  workspaceDocs: { get: () => Promise.resolve({ doc: { kind: "identity", content: "", exists: false } }) },
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));

function primaryCache(notice: AppProtocol.AgentSystemNotice) {
  const cache = new QueryClient();
  cache.setQueryData(chatKeys.sessionHistory(connectionScope(getConnectionSettings()), "primary"), {
    data: [{ notices: [{ eventId: "notice", event: { type: "systemNotice", data: { notice } } }] }],
  });
  return cache;
}

it("stops one visible Primary delegation without cancelling its sibling or exposing private IDs", async () => {
  const agentRef = { agentId: "reviewer", nodeId: "local" };
  const session = { id: "primary", title: "Review", nodeId: "local", boundAgentId: "reviewer", providerKind: "kernel", sessionKind: "primary" };
  api.sessions.get.mockReturnValueOnce({ session });
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null });
  const requestId = "private-request";
  const queued = { id: "private-first", requestId, agentId: "private-agent", queued: true };
  const running = { id: "private-second", requestId, agentId: "private-peer", queued: false };
  api.sessions.activity
    .mockResolvedValueOnce({ type: "delegations", items: [queued, running, { ...queued, id: "other", requestId: "other" }] })
    .mockResolvedValue({ type: "delegations", items: [running] });
  const notice: AppProtocol.AgentSystemNotice = { level: "info", content: {
    type: "primaryOutcome", data: { kind: "handoff", requestId, agentIds: [queued.agentId, running.agentId] },
  } };
  function Details() {
    const progress = useAgentProgress(session.id, agentRef);
    return <AgentDetails active computer={{ displayName: "Local", available: true }} agent={{
      agentRef, conversationSessionId: session.id, name: "Reviewer", providerKind: "kernel", enabled: true,
      available: true, definitionRevision: 1, system: false, activity: null, metadata: null,
    }} progress={progress} />;
  }
  const cache = primaryCache(notice);
  const invalidate = vi.spyOn(cache, "invalidateQueries");
  const view = render(<QueryClientProvider client={cache}>
    <AgentNames.Provider value={new Map([[queued.agentId, "Linus"], [running.agentId, "Turing"]])}>
      <Details />
    </AgentNames.Provider>
  </QueryClientProvider>);
  try {
    const button = await screen.findByRole("button", { name: "Stop task for Linus" });
    expect(api.sessions.activity).toHaveBeenCalledWith({ sessionId: session.id, action: { type: "delegations" } });
    expect(screen.getByText("Queued")).toBeTruthy();
    expect(screen.getByText("Running")).toBeTruthy();
    expect(view.container.textContent).not.toContain("private-");
    fireEvent.click(button);
    await waitFor(() => expect(screen.queryByText("Linus")).toBeNull());
    expect(api.sessions.activity).toHaveBeenLastCalledWith({ sessionId: session.id, action: { type: "cancelDelegation", id: queued.id } });
    expect(api.sessions.cancel).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Stop task for Turing" })).toBeTruthy();
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ["talos", expect.any(String), "session-history", session.id, undefined] });
    fireEvent.click(screen.getByRole("button", { name: "Stop request" }));
    await waitFor(() => expect(api.sessions.cancel).toHaveBeenCalledWith({ identity: { sessionId: session.id, turnId: requestId } }));
  } finally { view.unmount(); cache.clear(); }
});

it("answers delegated questions and approvals from the Primary with details closed", async () => {
  const requestId = "request";
  // No handoff notice in the loaded history page.
  const cache = new QueryClient();
  const agent = { nodeId: "remote", agentId: "lead" };
  cache.setQueryData(chatKeys.session(connectionScope(getConnectionSettings()), "primary"), {
    session: { id: "primary", nodeId: agent.nodeId, boundAgentId: agent.agentId, sessionKind: "primary" },
  });
  api.sessions.activity.mockClear().mockResolvedValue({ type: "delegations", items: [
    { id: "task", requestId, agentId: "peer", queued: false, waitingSessionIds: ["private-one", "private-two"] },
    { id: "sibling", requestId, agentId: "other", queued: false },
  ] });
  api.sessions.activeTurn.mockClear().mockImplementation(({ sessionId }: { sessionId: string }) => ({ activeTurn: {
    identity: { sessionId, turnId: sessionId + "-turn" }, messages: ["private-history"],
    pendingInput: { type: "userAction", action: {
      actionId: sessionId + "-action", state: "pending", callId: "call",
      params: sessionId === "private-one"
        ? { type: "question", params: { header: "Review", question: "Proceed?", options: [{ id: "yes", label: "Proceed now" }] } }
        : { type: "sandboxApproval", params: {
          toolName: "Bash", reason: "riskyCommand", presentation: { type: "command", command: "ls", cwd: "/workspace" },
          availableDecisions: ["allowOnce", "deny"],
        } },
    } },
  } }));
  function Conversation() {
    const progress = useAgentProgress("primary", agent);
    return <DelegatedActions nodeId="remote" waiting={progress.waiting} />;
  }
  const view = render(<QueryClientProvider client={cache}><Conversation /></QueryClientProvider>);
  try {
    const option = await screen.findByRole("button", { name: /Proceed now/ });
    const allow = await screen.findByRole("button", { name: "Allow once" });
    expect(view.container.textContent).not.toContain("private-");
    expect(api.sessions.activity).toHaveBeenCalledTimes(1);
    expect(api.sessions.activeTurn).toHaveBeenCalledTimes(2);
    expect(api.sessions.history).not.toHaveBeenCalled();
    fireEvent.click(option);
    fireEvent.click(allow);
    await waitFor(() => expect(api.turns.input).toHaveBeenCalledTimes(2));
    for (const sessionId of ["private-one", "private-two"]) {
      expect(api.turns.input).toHaveBeenCalledWith({
        identity: { sessionId, turnId: sessionId + "-turn" }, clientRequestId: null,
        input: { type: "userActionResponse", actionId: sessionId + "-action", response: sessionId === "private-one"
          ? { type: "question", response: { type: "selectedOption", optionId: "yes" } }
          : { type: "sandboxApproval", response: "allowOnce" } },
      });
    }
  } finally { view.unmount(); cache.clear(); }
});
