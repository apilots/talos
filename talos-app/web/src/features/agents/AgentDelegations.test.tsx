// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { type AppProtocol } from "@talos/sdk-core";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";
import { chatKeys } from "@/features/chat";
import { getConnectionSettings } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { primaryOutcome } from "../chat/__tests__/streaming-fixtures";
import { runningTurn } from "../chat/__tests__/running-turn-fixture";
import { DelegatedActions } from "./DelegatedActions";
import { useAgentProgress } from "./agent-status";
import { AgentDetails } from "./AgentDetails";

const api = vi.hoisted(() => ({
  turns: { input: vi.fn() },
  sessions: { history: vi.fn(), get: vi.fn(), activity: vi.fn(), activeTurn: vi.fn(), cancel: vi.fn().mockResolvedValue({ outcome: { type: "cancelled" } }) },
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
    api.sessions.cancel.mockResolvedValueOnce({ outcome: { type: "cleanupUnconfirmed", taskCount: 1 } });
    fireEvent.click(screen.getByRole("button", { name: "Stop request" }));
    await waitFor(() => expect(api.sessions.cancel).toHaveBeenCalledWith({ identity: { sessionId: session.id, turnId: requestId } }));
    expect(await screen.findByText("The agent has not confirmed that all tasks stopped.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Stop request" })).toBeNull();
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

it("follows the conversation's active turn without starting another poll or replaying cached state", async () => {
  const cache = new QueryClient();
  const key = chatKeys.activeTurn(connectionScope(getConnectionSettings()), "sess-1");
  const waiting = runningTurn({ state: "waitingForInput" });
  cache.setQueryData(key, { activeTurn: waiting });
  api.sessions.activeTurn.mockClear();
  function Status() {
    const { status } = useAgentProgress("sess-1");
    return <output>{status}</output>;
  }
  const view = render(<QueryClientProvider client={cache}><Status /></QueryClientProvider>);
  try {
    expect(screen.getByText("idle")).toBeTruthy();
    act(() => { cache.setQueryData(key, { activeTurn: { ...waiting, lastEventSeq: 12 } }); });
    expect(await screen.findByText("waiting")).toBeTruthy();
    act(() => { cache.setQueryData(key, { activeTurn: null }); });
    expect(await screen.findByText("idle")).toBeTruthy();
    expect(api.sessions.activeTurn).not.toHaveBeenCalled();
  } finally { view.unmount(); cache.clear(); }
});

it.each(["pending", "idle"])("celebrates confirmed member results once after an initially %s read", async initial => {
  const scope = connectionScope(getConnectionSettings());
  const cache = new QueryClient();
  const agent = { nodeId: "local", agentId: "lead" };
  cache.setQueryData(chatKeys.session(scope, "primary"), {
    session: { id: "primary", nodeId: "local", boundAgentId: "lead", sessionKind: "primary" },
  });
  const branch = (id: string, agentId: string) => ({ id, agentId, requestId: "task", queued: false });
  const first = branch("first", "one");
  const second = branch("second", "two");
  const cancelled = branch("cancelled", "three");
  const next = branch("next", "two");
  const snapshot = (items: AppProtocol.AgentDelegation[], completedIds: string[]) =>
    ({ type: "delegations", items, completedIds } as const);
  const historyKey = chatKeys.sessionHistory(scope, "primary");
  const handoff = primaryOutcome(1, { kind: "handoff", requestId: "task", agentIds: ["one", "two", "three"] }, "primary");
  const reply = primaryOutcome(2, { kind: "reply", requestId: "task", text: "Done", agentIds: [] }, "primary");
  api.sessions.activity.mockClear().mockResolvedValue(snapshot([], ["past"]));
  if (initial === "pending") api.sessions.activity.mockImplementationOnce(() => new Promise(() => {}));
  function Status() {
    const { status, members } = useAgentProgress("primary", agent);
    return <output>{[status, ...["one", "two", "three"].map(id => members.get(id) ?? "idle")].join("/")}</output>;
  }
  const view = render(<QueryClientProvider client={cache}><Status /></QueryClientProvider>);
  try {
    // A handoff must refresh even when an earlier read is still pending.
    await waitFor(() => expect(api.sessions.activity).toHaveBeenCalledOnce());
    api.sessions.activity.mockResolvedValue(snapshot([first, second, cancelled], ["past"]));
    cache.setQueryData(historyKey, { data: [{ notices: [handoff] }] });
    expect(await screen.findByText("collaborating/working/working/working")).toBeTruthy();
    vi.useFakeTimers();
    const update = async (items: AppProtocol.AgentDelegation[], completed: string[]) => {
      await act(async () => {
        cache.setQueriesData({ queryKey: ["talos", scope, "delegations"] }, snapshot(items, completed));
        await vi.advanceTimersByTimeAsync(1);
      });
    };
    await update([second], [first.id]);
    expect(screen.getByText("collaborating/completed/working/idle")).toBeTruthy();
    await update([next], [first.id, second.id]);
    expect(screen.getByText("collaborating/completed/working/idle")).toBeTruthy();
    // The final reply can settle before the next poll. The previous idle cache must
    // not erase the in-flight branch before the fresh completion snapshot arrives.
    api.sessions.activity.mockResolvedValue(snapshot([], [first.id, second.id, next.id]));
    cache.setQueryData(historyKey, { data: [{ notices: [handoff] }, { notices: [reply] }] });
    await vi.waitFor(() => expect(screen.getByText("idle/completed/completed/idle")).toBeTruthy());
    await act(async () => { await vi.advanceTimersByTimeAsync(2700); });
    await update([], [first.id, second.id, next.id, "past"]);
    expect(screen.getByText("idle/idle/idle/idle")).toBeTruthy();
  } finally { view.unmount(); cache.clear(); vi.useRealTimers(); }
});
