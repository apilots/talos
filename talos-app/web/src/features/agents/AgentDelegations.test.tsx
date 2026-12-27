// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { type AppProtocol } from "@talos/sdk-core";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { AgentDetails } from "./AgentDetails";

const api = vi.hoisted(() => ({
  sessions: { get: vi.fn(), activity: vi.fn(), activeTurn: vi.fn(), cancel: vi.fn() },
  workspaceDocs: { get: () => Promise.resolve({ doc: { kind: "identity", content: "", exists: false } }) },
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));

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
  const cache = new QueryClient();
  const invalidate = vi.spyOn(cache, "invalidateQueries");
  const view = render(<QueryClientProvider client={cache}>
    <AgentNames.Provider value={new Map([[queued.agentId, "Linus"], [running.agentId, "Turing"]])}>
      <AgentDetails active computer={{ displayName: "Local", available: true }} agent={{
        agentRef, conversationSessionId: session.id, name: "Reviewer", providerKind: "kernel", enabled: true,
        available: true, definitionRevision: 1, system: false, activity: null, metadata: null,
      }} progress={{ status: "working", work: new Map([[requestId, { id: "notice", notice }]]), activity: [], hidden: new Set(), contacts: new Map() }} />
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
