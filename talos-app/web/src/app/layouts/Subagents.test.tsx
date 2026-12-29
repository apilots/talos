// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import type { ChatRenderBlock, ChatTimelineItem } from "@/shared/types/ui";
import { useConversationBlocks, useSideQuestion } from "@/features/chat";
import { chatKeys } from "@/features/chat/hooks/chat-query-keys";
import { historyTextItem, sessionHistory } from "@/features/chat/__tests__/streaming-fixtures";
import { SubagentsMenu } from "./SubagentsMenu";
import { SideChatPanel } from "./SideChatPanel";
import { SubagentsPanel } from "./SubagentsPanel";

const api = vi.hoisted(() => ({
  artifacts: vi.fn(),
  history: vi.fn(),
  gitCheckout: vi.fn(),
  events: vi.fn<(id: string, after: string | undefined, onEvent: unknown, signal: AbortSignal) => Promise<void>>(() => new Promise(() => undefined)),
  activeTurn: vi.fn(),
  sideChat: vi.fn(),
  subagents: vi.fn(),
}));

vi.mock("@/shared/api/client", async original => ({
  ...await original<typeof import("@/shared/api/client")>(),
  getTalosClient: () => ({
    fs: { gitCheckout: api.gitCheckout },
    capabilities: { read: () => ({ sessionArtifacts: true }) },
    artifacts: { list: api.artifacts },
    models: { list: () => Promise.resolve({ models: [] }) },
    sessions: api,
    turns: { events: api.events },
  }),
}));

beforeEach(() => {
  api.events.mockClear();
  api.activeTurn.mockResolvedValue({ activeTurn: null, latestEventId: "ev_2", lastCompletedEventSeq: 2 });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(async () => { cleanup(); vi.unstubAllGlobals(); await i18n.changeLanguage("en"); });

function Workspace() {
  const open = useAppStore(state => state.workspaceOpen);
  return <>
    <SubagentsMenu sessionId="root" project="talos" />
    {open && <SubagentsPanel sessionId="root" visible />}
  </>;
}

it("reconciles a lost /side receipt after leaving and reopening the Session", async () => {
  const client = new QueryClient();
  const key = "persisted-side-draft";
  const store = useAppStore.getState();
  store.saveComposerDraft(key, "/side Progress?");
  const mount = () => renderHook(() => useSideQuestion("main", "local", undefined, key), {
    wrapper: ({ children }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  api.sideChat.mockReset().mockRejectedValueOnce(new Error("Lost reply"))
    .mockResolvedValue({ type: "accepted", turn: { sessionId: "side", turnId: "first" } });
  const first = mount();
  await expect(first.result.current("Progress?")).rejects.toThrow("Lost reply");
  first.unmount();
  await mount().result.current("Progress?");
  expect(api.sideChat.mock.calls[0]).toEqual(api.sideChat.mock.calls[1]);
  store.saveComposerDraft(key, "");
  expect(useAppStore.getState().composerRequests[key]).toBeUndefined();
});

it("keeps an empty Side local, recovers a lost admission and reopens the saved transcript", async () => {
  const store = useAppStore.getState();
  store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "main" } }, true);
  const tab = { kind: "sideChat" as const, sessionId: "main", id: "draft", draft: true, nodeId: "local" };
  store.openWorkspaceWindow(tab);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(chatKeys.conversation(connectionScope(store.connection), "main"), {
    session: { id: "main", nodeId: "local", sessionKind: "standard", providerKind: "kernel" },
  });
  api.sideChat.mockReset().mockRejectedValueOnce(new Error("Offline"))
    .mockResolvedValue({ type: "accepted", turn: { sessionId: "side", turnId: "question" } });
  api.history.mockResolvedValue(sessionHistory([historyTextItem("answer", "assistant_text", "final_answer", "Migration completed")]));
  function Panel() {
    const side = useAppStore(state => state.workspaceWindows[0]);
    return side?.kind === "sideChat" ? <SideChatPanel key={side.id} window={side} visible /> : null;
  }
  render(<QueryClientProvider client={client}><Panel /></QueryClientProvider>);
  const editor = await screen.findByRole("textbox", { name: "Ask about the main session" });
  await waitFor(() => expect(editor).toHaveFocus());
  expect(api.sideChat).not.toHaveBeenCalled();
  fireEvent.change(editor, { target: { value: "Progress?" } });
  fireEvent.keyDown(editor, { key: "Enter" });
  await screen.findByRole("alert");
  expect(editor).toHaveValue("Progress?");
  fireEvent.keyDown(editor, { key: "Enter" });
  expect(await screen.findByText("Migration completed")).toBeVisible();
  expect(api.sideChat.mock.calls[0]).toEqual(api.sideChat.mock.calls[1]);
  expect(api.sideChat.mock.calls[0]?.[0]).toMatchObject({ sessionId: "main", action: { type: "ask", sideId: null, text: "Progress?" } });
  expect(api.history).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "side" }));
  fireEvent.click(screen.getByRole("button", { name: "Continue in main chat" }));
  expect(await screen.findByRole("textbox", { name: "Message to main chat" })).toHaveValue("Migration completed");
  expect(await screen.findByRole("button", { name: "Send and start reply" })).toBeEnabled();
  fireEvent.change(screen.getByRole("textbox", { name: "Message to main chat" }), { target: { value: "Edited" } });
  api.history.mockRejectedValueOnce(new Error("Offline"));
  await act(async () => { await client.invalidateQueries({ queryKey: chatKeys.sessionHistory(connectionScope(store.connection), "side", "local") }); });
  fireEvent.click(await screen.findByRole("button", { name: "Try again" }));
  expect(await screen.findByRole("textbox", { name: "Message to main chat" })).toHaveValue("Edited");
  expect(api.sideChat).toHaveBeenCalledTimes(2);
  api.sideChat.mockRejectedValueOnce(new Error("Lost reply"))
    .mockResolvedValueOnce({ type: "shared", turn: { sessionId: "main", turnId: "new" } });
  const confirm = screen.getByRole("button", { name: "Send and start reply" });
  const parentKey = chatKeys.activeTurn(connectionScope(store.connection), "main");
  let finishCheck!: () => void;
  api.activeTurn.mockImplementationOnce(() => new Promise(resolve => {
    finishCheck = () => resolve({ activeTurn: { state: "waitingForInput" } });
  }));
  fireEvent.click(confirm);
  await waitFor(() => expect(finishCheck).toBeDefined());
  expect(confirm).toBeDisabled();
  finishCheck();
  await screen.findByText(/Delivery unconfirmed/);
  expect(confirm).toBeDisabled();
  await act(async () => { await client.invalidateQueries({ queryKey: parentKey }); });
  await waitFor(() => expect(confirm).toBeEnabled());
  fireEvent.click(confirm);
  await waitFor(() => expect(screen.queryByRole("textbox", { name: "Message to main chat" })).toBeNull());
  expect(api.sideChat.mock.calls[2]).toEqual(api.sideChat.mock.calls[3]);
  expect(api.sideChat.mock.calls[2][0]).toMatchObject({ action: { type: "startMain", sideId: "side", text: "Edited" } });
  fireEvent.click(screen.getByRole("button", { name: "New side chat" }));
  expect(useAppStore.getState().workspaceWindows).toHaveLength(2);
  act(() => store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "other" } }, true));
  expect(screen.queryByText("Migration completed")).toBeNull();
});

it("leaves suggestions and explicit send requests to the Side model", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const store = useAppStore.getState();
  store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "main" } }, true);
  client.setQueryData(chatKeys.conversation(connectionScope(store.connection), "main"), {
    session: { id: "main", nodeId: "local", sessionKind: "standard", providerKind: "kernel" },
  });
  api.history.mockResolvedValue(sessionHistory([historyTextItem("answer", "assistant_text", "final_answer",
    "Private notes: 发给主会话：secret\n建议同步给主会话：采用方案 B")]));
  api.sideChat.mockReset().mockResolvedValue({ type: "accepted", turn: { sessionId: "saved", turnId: "follow" } });
  api.activeTurn.mockImplementation(({ sessionId }) => Promise.resolve({
    latestEventId: "ev_2", lastCompletedEventSeq: 2,
    activeTurn: sessionId === "main" ? { identity: { turnId: "target" }, state: "running" } : null,
  }));
  const tab = { kind: "sideChat" as const, id: "saved", sessionId: "main", nodeId: "local", draft: false };
  render(<QueryClientProvider client={client}><SideChatPanel visible window={tab} /></QueryClientProvider>);
  expect(await screen.findByText(/采用方案 B/)).toBeVisible();
  expect(screen.queryByRole("button", { name: "Continue in main chat" })).toBeNull();
  expect(api.sideChat).not.toHaveBeenCalled();
  const editor = screen.getByRole("textbox", { name: "Ask about the main session" });
  const text = "把刚才的结论发给主会话";
  fireEvent.change(editor, { target: { value: text } });
  fireEvent.keyDown(editor, { key: "Enter" });
  await waitFor(() => expect(api.sideChat).toHaveBeenCalledTimes(1));
  expect(api.sideChat.mock.calls[0][0]).toMatchObject({ sessionId: "main",
    action: { type: "ask", sideId: "saved", text },
  });
});

it("collapses Sides by default and opens a saved discussion without a creation action", async () => {
  const store = useAppStore.getState();
  store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "project" } }, true);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  api.subagents.mockResolvedValue({ data: [], nextCursor: null });
  api.artifacts.mockResolvedValue({ data: [], nextCursor: null });
  api.gitCheckout.mockResolvedValue({ checkout: null });
  const page = { type: "list", data: ["Release", "Build", "Design", "Testing"].map(title => ({ title, sessionId: title })), nextCursor: null };
  api.sideChat.mockReset().mockResolvedValueOnce({ ...page, data: [] }).mockResolvedValue(page);
  render(<QueryClientProvider client={client}><SubagentsMenu sessionId="project" nodeId="local" /></QueryClientProvider>);
  const toggle = () => screen.findByRole("button", { name: "Sides", expanded: false });
  const overview = screen.getByRole("button", { name: "Session overview" });
  fireEvent.click(overview);
  fireEvent.click(await toggle());
  expect(await screen.findByText("No side chats yet")).toBeVisible();
  expect(screen.queryByRole("button", { name: "New side chat" })).toBeNull();
  await act(async () => { await client.invalidateQueries({ queryKey: chatKeys.sideChats(connectionScope(store.connection), "project") }); });
  expect(await screen.findByText("Release")).toBeVisible();
  expect(screen.queryByText("Testing")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "View all" }));
  expect(screen.queryByRole("button", { name: "New side chat" })).toBeNull();
  expect(screen.getByText("Testing")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Sides", expanded: true }));
  expect(screen.queryByText("Release")).toBeNull();
  fireEvent.click(await toggle());
  fireEvent.click(screen.getByText("Build"));
  expect(useAppStore.getState().workspaceWindows).toContainEqual(expect.objectContaining({ kind: "sideChat", sessionId: "project", id: "Build" }));
  fireEvent.click(overview);
  expect(await toggle()).toBeVisible();
  expect(screen.queryByText("Release")).toBeNull();
});

it("opens the Subagents menu row, then the list and a read-only child transcript", async () => {
  const store = useAppStore.getState();
  store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "root" } }, true);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(chatKeys.conversation(connectionScope(store.connection), "root"), { session: { id: "root", nodeId: "local" } });
  const checkoutRoot = "/Users/developer/.talos/worktrees/talos/payment-fix";
  api.gitCheckout.mockResolvedValue({ checkout: { checkoutRoot, currentBranch: "refs/heads/feature/payment-fix", branches: [] } });
  api.artifacts.mockResolvedValue({ data: [{ file: { fileId: "demo" }, status: "saved" }], nextCursor: "more" });
  api.subagents.mockResolvedValue({
    data: [{ subagent: { sessionId: "child", path: "/root/Verify" }, status: "completed",
      statusAt: 1, modelSelection: { modelRef: { provider: "deepseek", id: "deepseek-v4-pro" }, reasoningEffort: "high" } }],
    nextCursor: null,
  });
  api.history.mockResolvedValue(sessionHistory([historyTextItem("answer", "assistant_text", "final_answer", "Checks passed")]));
  render(<QueryClientProvider client={client}><Workspace /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Session overview" }));
  expect(await screen.findByText("talos · feature/payment-fix")).toBeVisible();
  expect(screen.getByText(checkoutRoot)).toBeVisible();
  expect(api.gitCheckout).toHaveBeenCalledWith({ source: { kind: "session", sessionId: "root" } });
  const artifacts = await screen.findByRole("button", { name: "Artifacts" });
  await waitFor(() => expect(artifacts).toHaveTextContent("1+"));
  expect(api.artifacts).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "root" }));
  fireEvent.click(artifacts);
  expect(useAppStore.getState().workspaceWindows).toContainEqual({ kind: "artifacts", sessionId: "root" });
  act(() => useAppStore.getState().openWorkspaceWindow({ kind: "artifacts", sessionId: "root", nodeId: "local" }));
  expect(useAppStore.getState().workspaceWindows.filter(w => w.kind === "artifacts"))
    .toEqual([{ kind: "artifacts", sessionId: "root", nodeId: "local" }]);
  fireEvent.click(screen.getByRole("button", { name: "Session overview" }));
  const subagents = await screen.findByRole("button", { name: "Open Subagents" });
  expect(subagents).toHaveTextContent("Subagents");
  expect(subagents).toHaveTextContent("1");
  fireEvent.click(subagents);
  const row = await screen.findByRole("button", { name: /Verify/ });
  expect(row).not.toHaveTextContent("deepseek");
  fireEvent.click(row);
  const header = (await screen.findByRole("heading", { name: "Verify" })).closest("header");
  expect(header).toHaveTextContent("Verifydeepseek-v4-pro · High");
  expect(header?.querySelector(".agent-avatar")).toBeVisible();
  expect(await screen.findByText("Checks passed")).toBeVisible();
  expect(api.history).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "child" }));
  expect(screen.queryByRole("textbox")).toBeNull();
  await waitFor(() => expect(api.events).toHaveBeenCalled());
  const subscription = api.events.mock.calls.at(-1);
  expect(subscription?.[0]).toBe("child");
  const key = chatKeys.subagents(connectionScope(store.connection), "root");
  const original = client.getQueryData(key);
  await act(async () => { client.setQueryData(key, { pages: [{ data: [], nextCursor: "another" }], pageParams: [null] }); await Promise.resolve(); });
  await waitFor(() => expect(row).not.toBeInTheDocument());
  expect(screen.getByText("Checks passed")).toBeVisible();
  await act(async () => { client.setQueryData(key, original); await Promise.resolve(); });
  await waitFor(() => expect(screen.getAllByText("Verify")).toHaveLength(2));
  expect(screen.getByRole("button", { name: "Back to Subagents" })).toBeVisible();
  await act(async () => { await i18n.changeLanguage("zh-CN"); });
  expect(header).toHaveTextContent("deepseek-v4-pro · High");
  fireEvent.click(screen.getByRole("button", { name: "返回 Subagents 列表" }));
  expect(await screen.findByRole("button", { name: /Verify/ })).toHaveFocus();
  expect(subscription?.[3].aborted).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "会话概览" }));
  expect(await screen.findByText("Subagents")).toBeVisible();
  expect(screen.getByRole("button", { name: "打开 Subagents 列表" })).toBeVisible();
});

it("keeps actionable collaboration errors and ordinary tools, with a fallback for older servers", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const call: ChatTimelineItem = {
    kind: "tool_call", itemId: "1", callId: "spawn", phase: "acting", status: "completed",
    toolName: "spawn_agent", arguments: {}, progress: [], startedAtMs: 1,
  };
  const failed = { ...call, itemId: "2", isError: true };
  const ordinary = { ...call, itemId: "3", toolName: "Read" };
  const blocks: ChatRenderBlock[] = [{ id: "turn", kind: "timeline", items: [call, failed, ordinary] }];
  api.subagents.mockResolvedValue({ data: [], nextCursor: null });
  const { result } = renderHook(() => useConversationBlocks("root", blocks, true), {
    wrapper: ({ children }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>,
  });
  expect(result.current).toEqual([{ ...blocks[0], items: [failed, ordinary] }]);
  expect(blocks[0]).toMatchObject({ items: [call, failed, ordinary] });
  api.subagents.mockRejectedValueOnce(new Error("Unsupported"));
  await act(async () => { await client.invalidateQueries(); });
  await waitFor(() => expect(result.current).toEqual(blocks));
});

it("shows a detached checkout without a named project and clears its path after a failed refresh", async () => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const checkoutRoot = "/tmp/linked checkout";
  api.subagents.mockResolvedValue({ data: [], nextCursor: null });
  api.gitCheckout.mockResolvedValue({ checkout: { checkoutRoot, currentBranch: null, branches: [] } });
  render(<QueryClientProvider client={client}><SubagentsMenu sessionId="terminal" /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Session overview" }));
  expect(await screen.findByText("Detached HEAD")).toBeVisible();
  expect(screen.getByText(checkoutRoot)).toBeVisible();
  api.gitCheckout.mockRejectedValueOnce(new Error("Checkout unavailable"));
  await act(async () => { await client.invalidateQueries(); });
  await waitFor(() => expect(screen.queryByText(checkoutRoot)).toBeNull());
  expect(screen.queryByText("Detached HEAD")).toBeNull();
});

it.each(["Notes", undefined])("omits Git details without a checkout for project %s", async project => {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  api.subagents.mockResolvedValue({ data: [], nextCursor: null });
  api.gitCheckout.mockResolvedValue({ checkout: null });
  render(<QueryClientProvider client={client}><SubagentsMenu sessionId="plain" project={project} /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Session overview" }));
  const subagents = await screen.findByRole("button", { name: "Open Subagents" });
  await waitFor(() => expect(subagents).toHaveTextContent("0"));
  await waitFor(() => expect(client.isFetching()).toBe(0));
  if (project) expect(screen.getByText(project)).toBeVisible();
  else expect(screen.queryByText("Current project")).toBeNull();
  expect(screen.queryByText("Detached HEAD")).toBeNull();
});
