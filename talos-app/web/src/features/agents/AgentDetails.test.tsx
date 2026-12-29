// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { loop } from "@/features/automation/automation.test-support";
import { MemoryRouter } from "react-router-dom";
import { AgentDetails } from "./AgentDetails";

const api = vi.hoisted(() => ({
  models: { list: () => ({ agentCapabilities: { backgroundWork: true, accountStatus: false, nativeHistory: true, dynamicInput: true } }) },
  files: { list: vi.fn() },
  automation: { list: vi.fn(), execute: vi.fn() },
  sessions: {
    list: vi.fn(),
    get: vi.fn(({ sessionId }: { sessionId: string }) => ({ session: { id: sessionId, title: "Review", nodeId: "local", boundAgentId: "reviewer", providerKind: "kernel" } })),
    activity: vi.fn(),
    history: vi.fn(),
    activeTurn: vi.fn(),
    cancel: vi.fn().mockResolvedValue({ outcome: { type: "cancelled" } }),
  },
  workspaceDocs: { get: vi.fn((kind: string) => Promise.resolve({ doc: { kind, content: kind === "memory" ? "---\ntype: UserWorkspaceMemory\n---\n# Memory\n<!-- talos:managed -->\nRemembered preference" : "# Identity", exists: true } })), put: vi.fn() },
}));
vi.mock("@/shared/api/client", () => ({ getTalosClient: () => api }));

function renderKernelDetails(cache: QueryClient, nodeId = "local", inheritedSessionIds?: string[]) {
  return render(<QueryClientProvider client={cache}>
    <AgentDetails active inheritedSessionIds={inheritedSessionIds} computer={{ displayName: "Local", available: true }} agent={{
      agentRef: { agentId: "reviewer", nodeId }, conversationSessionId: "s1",
      name: "Reviewer", providerKind: "kernel", enabled: true, available: true,
      definitionRevision: 1, system: false, activity: null, metadata: null,
    }} />
  </QueryClientProvider>);
}

it("stops the displayed turn even when its successor is already running", async () => {
  const turn = (turnId: string) => ({ activeTurn: { identity: { sessionId: "s1", turnId }, messages: [] } });
  api.sessions.activeTurn.mockResolvedValueOnce(turn("first")).mockResolvedValue(turn("next"));
  const cache = new QueryClient();
  const view = renderKernelDetails(cache);
  try {
    fireEvent.click(await screen.findByRole("button", { name: "Stop" }));
    await waitFor(() => expect(api.sessions.cancel).toHaveBeenCalledWith({
      identity: { sessionId: "s1", turnId: "first" },
    }));
  } finally {
    view.unmount();
    cache.clear();
  }
});

it("previews the selected Agent memory without editing controls", async () => {
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null });
  const cache = new QueryClient();
  const agentRef = { nodeId: "computer-b", agentId: "reviewer" };
  const view = renderKernelDetails(cache, agentRef.nodeId);
  try {
    const toggle = screen.getByText("Memory").closest("details")!;
    toggle.open = true;
    fireEvent(toggle, new Event("toggle"));
    await screen.findByText("Remembered preference");
    expect(api.workspaceDocs.get).toHaveBeenCalledWith("memory", agentRef);
    expect(toggle.textContent).not.toContain("UserWorkspaceMemory");
    expect(toggle.textContent).not.toContain("talos:managed");
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /edit|save/i })).toBeNull();
    expect(api.workspaceDocs.put).not.toHaveBeenCalled();
  } finally { view.unmount(); cache.clear(); }
});

function nativeDetails(cache: QueryClient, sessionId: string | null = "s1", active = true, agentId = "reviewer") {
  return <QueryClientProvider client={cache}><MemoryRouter>
    <AgentDetails active={active} computer={{ displayName: "Local", available: true }} agent={{
      agentRef: { agentId, nodeId: "local" }, conversationSessionId: sessionId,
      name: "Reviewer", providerKind: "codex", enabled: true, available: true,
      definitionRevision: 1, system: false, activity: null, metadata: null,
    }} />
  </MemoryRouter></QueryClientProvider>;
}

it("shows native output, cancels only the selected work kind and reads history on demand", async () => {
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null });
  const terminal = {
    id: "shared", kind: "terminal", title: "Build", status: "running", cancellable: true,
    output: [{ type: "bash_output", stdout: "Built one package", stderr: "", status: "running" }],
  };
  api.sessions.activity.mockResolvedValueOnce({ type: "backgroundWork", items: [
    { kind: "tool", id: "shared", title: "Review file", status: null, cancellable: false, output: [] }, terminal,
  ] }).mockResolvedValueOnce({ type: "cancelWork", item: { ...terminal, status: "cancelled", cancellable: false } })
    .mockResolvedValueOnce({ type: "nativeHistory", messages: [{ id: "m1", role: "assistant", text: "Provider-only message" }] })
    .mockResolvedValueOnce({ type: "backgroundWork", items: [] });
  const cache = new QueryClient();
  const view = render(nativeDetails(cache));
  try {
    fireEvent.click(await screen.findByText("Output"));
    expect(screen.getByText("Built one package")).toBeTruthy();
    expect(screen.getByText("Tool · Status unknown")).toBeTruthy();
    expect(api.sessions.activity).toHaveBeenCalledExactlyOnceWith({ sessionId: "s1", action: { type: "backgroundWork" } });
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await screen.findByText("Terminal · Cancelled");
    expect(api.sessions.activity).toHaveBeenLastCalledWith({ sessionId: "s1", action: { type: "cancelWork", kind: "terminal", id: "shared" } });
    expect(screen.getByText("Review file")).toBeTruthy();
    fireEvent.click(screen.getByText("Provider history"));
    await screen.findByText("Provider-only message");
    await waitFor(() => expect(screen.queryByText("Review file")).toBeNull());
    expect(api.sessions.activity).toHaveBeenLastCalledWith({ sessionId: "s1", action: { type: "backgroundWork" } });
  } finally { view.unmount(); cache.clear(); }
});

it("discovers work after a Turn, follows live output and stops refreshing once cancellation settles", async () => {
  vi.useFakeTimers();
  const cache = new QueryClient();
  const terminal = {
    id: "t1", kind: "terminal", title: "Build", status: "running", cancellable: true, output: [],
  };
  const output = [{ type: "bash_output", stdout: "Building package", stderr: "", status: "running" }];
  let completed = 0;
  api.sessions.activeTurn.mockImplementation(() => ({ activeTurn: null, lastCompletedEventSeq: completed }));
  api.sessions.activity.mockReset()
    .mockResolvedValueOnce({ type: "backgroundWork", items: [] })
    .mockResolvedValueOnce({ type: "backgroundWork", items: [terminal] })
    .mockResolvedValueOnce({ type: "backgroundWork", items: [{ ...terminal, output }] })
    .mockResolvedValueOnce({ type: "cancelWork", item: { ...terminal, output, cancellable: false } })
    .mockResolvedValueOnce({ type: "backgroundWork", items: [{ ...terminal, status: "cancelled", cancellable: false }] });
  const view = render(nativeDetails(cache));
  const advance = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  try {
    await advance(10);
    await advance(8_000);
    expect(api.sessions.activity).toHaveBeenCalledTimes(1);
    completed = 31;
    await advance(4_000);
    expect(screen.getByText("Build")).toBeTruthy();
    await advance(2_000);
    fireEvent.click(screen.getByText("Output"));
    expect(screen.getByText("Building package")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await advance(2_010);
    expect(screen.getByText("Terminal · Cancelled")).toBeTruthy();
    await advance(8_000);
    expect(api.sessions.activity).toHaveBeenCalledTimes(5);
  } finally {
    view.unmount();
    cache.clear();
    vi.useRealTimers();
  }
});

it("pauses failed task reads and never refreshes a hidden or previous Session", async () => {
  vi.useFakeTimers();
  const cache = new QueryClient();
  const task = { id: "shared", kind: "tool", title: "First job", status: "queued", cancellable: true, output: [] };
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null, lastCompletedEventSeq: 1 });
  api.sessions.activity.mockReset()
    .mockResolvedValueOnce({ type: "backgroundWork", items: [task] })
    .mockRejectedValueOnce(new Error("Computer offline"))
    .mockResolvedValueOnce({ type: "backgroundWork", items: [{ ...task, title: "Next job" }] });
  const view = render(nativeDetails(cache));
  const advance = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  try {
    await advance(10);
    await advance(2_010);
    expect(screen.getByRole("alert")).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Stop" }).disabled).toBe(true);
    await advance(6_000);
    expect(api.sessions.activity).toHaveBeenCalledTimes(2);
    view.rerender(nativeDetails(cache, "s2"));
    await advance(10);
    expect(screen.getByText("Next job")).toBeTruthy();
    expect(screen.queryByText("First job")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.sessions.activity).toHaveBeenLastCalledWith({ sessionId: "s2", action: { type: "backgroundWork" } });
    view.rerender(nativeDetails(cache, "s2", false));
    await advance(6_000);
    expect(api.sessions.activity).toHaveBeenCalledTimes(3);
  } finally {
    view.unmount();
    cache.clear();
    vi.useRealTimers();
  }
});

it("waits for the first Agent turn before listing files and preserves file errors", async () => {
  const missing = new TalosApiError({ code: AppProtocol.ErrorCode.ResourceNotFound, message: "Missing", localization: null });
  api.sessions.get.mockRejectedValueOnce(missing);
  api.files.list.mockRejectedValueOnce(missing);
  const cache = new QueryClient();
  const view = render(nativeDetails(cache));
  try {
    fireEvent.click(screen.getByRole("tab", { name: "Library" }));
    await screen.findByText("No files yet");
    expect(api.files.list).not.toHaveBeenCalled();
    await act(async () => { await cache.invalidateQueries(); });
    await screen.findByRole("alert");
    expect(api.files.list).toHaveBeenCalledWith({ sessionId: "s1", limit: 50 });
  } finally { view.unmount(); cache.clear(); }
});

it("keeps a denied Agent conversation visible as a Library error", async () => {
  api.sessions.get.mockRejectedValueOnce(new TalosApiError({
    code: AppProtocol.ErrorCode.PermissionDenied, message: "Denied", localization: null,
  }));
  const cache = new QueryClient();
  const view = render(nativeDetails(cache));
  try {
    fireEvent.click(screen.getByRole("tab", { name: "Library" }));
    await screen.findByRole("alert");
    expect(screen.queryByText("No files yet")).toBeNull();
  } finally { view.unmount(); cache.clear(); }
});

it("pages Work summaries on demand without opening private sessions or retaining another Agent's rows", async () => {
  const cache = new QueryClient();
  const item = { id: "work-123456", title: "Check tests", lastActivity: 1_700_000_000_000, hasActiveTurn: true };
  api.sessions.list.mockReset()
    .mockResolvedValueOnce({ sessions: [item], nextCursor: "older" })
    .mockResolvedValueOnce({ sessions: [item, { ...item, id: "private-abcdef", title: "Untitled Session", hasActiveTurn: false }] })
    .mockResolvedValueOnce({ sessions: [] });
  api.sessions.history.mockClear();
  const view = render(nativeDetails(cache, null, false));
  try {
    fireEvent.click(screen.getByRole("tab", { name: "Work" }));
    expect(api.sessions.list).not.toHaveBeenCalled();
    view.rerender(nativeDetails(cache, null));
    await screen.findByText(item.title);
    const query = { nodeId: "local", kind: "work", boundAgentId: "reviewer", projectId: null, offset: null, limit: 20 };
    expect(api.sessions.list).toHaveBeenCalledWith(query, expect.any(AbortSignal));
    expect(screen.getByText("Running")).toBeTruthy();
    expect(view.container.querySelector("time")?.dateTime).toBe(new Date(item.lastActivity).toISOString());
    fireEvent.click(screen.getByRole("button", { name: "Load more" }));
    await screen.findByText("Work session · abcdef");
    expect(screen.getAllByText(item.title)).toHaveLength(1);
    expect(screen.getByText("Idle")).toBeTruthy();
    expect(api.sessions.list).toHaveBeenLastCalledWith({ ...query, after: "older" }, expect.any(AbortSignal));
    expect(screen.queryByRole("link")).toBeNull();
    expect(api.sessions.history).not.toHaveBeenCalled();
    view.rerender(nativeDetails(cache, "s2", true, "planner"));
    expect(screen.queryByText(item.title)).toBeNull();
    await screen.findByText("No work sessions yet");
    expect(api.sessions.list).toHaveBeenLastCalledWith({ ...query, boundAgentId: "planner" }, expect.any(AbortSignal));
  } finally { view.unmount(); cache.clear(); }
});

it("scopes Routines to the verified conversation, supports ended items and shared invalidation", async () => {
  api.sessions.activeTurn.mockResolvedValue({ activeTurn: null });
  api.automation.list.mockReset().mockImplementation(({ scope }: { scope: string }) => Promise.resolve({
    data: scope === "ended"
      ? [{ type: "loop", loopTask: loop({ id: "loop-ended", prompt: "Old check", status: "stopped", stopReason: "userStopped" }) }]
      : [{ type: "loop", loopTask: loop({ schedule: { type: "fixedInterval", minutes: 10 } }) }],
    nextCursor: null,
  }));
  api.automation.execute.mockReset().mockResolvedValue({ effect: "applied", createdObject: null, boundOrigin: null, snapshot: { sessionId: "s1", goal: null, loops: [] } });
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const invalidate = vi.spyOn(cache, "invalidateQueries");
  const view = render(nativeDetails(cache));
  try {
    const activityTab = screen.getByRole("tab", { name: "Activity" });
    fireEvent.keyDown(activityTab, { key: "ArrowRight" });
    expect(screen.getByRole("tab", { name: "Routines" }).getAttribute("aria-selected")).toBe("true");
    await screen.findByText("Check CI");
    expect(api.automation.list).toHaveBeenCalledWith({ sessionId: "s1", scope: "unfinished", cursor: null, limit: 30 });
    expect(screen.queryByRole("link")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Stop Loop" }));
    await waitFor(() => expect(api.automation.execute).toHaveBeenCalledWith({
      sessionId: "s1",
      action: { target: "loop", action: { type: "stop", loopId: "loop-1" } },
    }));
    expect(invalidate).toHaveBeenCalledWith({ queryKey: ["talos", expect.any(String), "automation"] });

    fireEvent.click(screen.getByRole("button", { name: "Ended" }));
    await screen.findByText("Old check");
    expect(api.automation.list).toHaveBeenCalledWith({ sessionId: "s1", scope: "ended", cursor: null, limit: 30 });
  } finally { view.unmount(); cache.clear(); }
});

it("shows an empty Routines state before first contact without falling back to the global list and allows explicit creation", async () => {
  const missing = new TalosApiError({ code: AppProtocol.ErrorCode.ResourceNotFound, message: "Missing", localization: null });
  api.sessions.get.mockRejectedValueOnce(missing);
  api.automation.list.mockReset();
  api.automation.execute.mockReset().mockResolvedValue({ effect: "applied", createdObject: { type: "goal", goalId: "g1" }, boundOrigin: null, snapshot: { sessionId: "s1", goal: null, loops: [] } });
  const cache = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const view = render(nativeDetails(cache));
  try {
    fireEvent.click(screen.getByRole("tab", { name: "Routines" }));
    await screen.findByText("No routines yet");
    expect(api.automation.list).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "New routine" }));
    fireEvent.change(screen.getByRole("textbox", { name: "Instructions" }), { target: { value: "Keep tests green" } });
    fireEvent.change(screen.getByRole("spinbutton", { name: "Token budget (optional)" }), { target: { value: "5000" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.automation.execute).toHaveBeenCalledWith({
      sessionId: "s1",
      action: { target: "goal", action: { type: "create", objective: "Keep tests green", tokenBudget: 5000 } },
    }));
  } finally { view.unmount(); cache.clear(); }
});

it("opens inherited history on demand without enabling execution on the archived session", async () => {
  api.sessions.history.mockResolvedValue({ data: [], nextCursor: null, lastStableEventId: null });
  const cache = new QueryClient();
  const view = renderKernelDetails(cache, "local", ["old-session"]);
  try {
    expect(api.sessions.history).not.toHaveBeenCalled();
    fireEvent.click(screen.getByText("Inherited sessions · Read only"));
    fireEvent.click(screen.getByRole("button", { name: "old-session" }));
    await screen.findByText("No messages in this session");
    expect(api.sessions.history).toHaveBeenCalledWith({
      sessionId: "old-session", cursor: null, sort: "desc", limit: 20, passive: true,
    });
    expect(screen.queryByRole("textbox")).toBeNull();
  } finally { view.unmount(); cache.clear(); }
});
