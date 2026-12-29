// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { expect, it } from "vitest";
import { api } from "./ChildSessions.test-utils";
import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import type { ChatRenderBlock, ChatTimelineItem } from "@/shared/types/ui";
import { useConversationBlocks } from "@/features/chat";
import { chatKeys } from "@/features/chat/hooks/chat-query-keys";
import { historyTextItem, sessionHistory } from "@/features/chat/__tests__/streaming-fixtures";
import { SubagentsMenu } from "./SubagentsMenu";
import { SubagentsPanel } from "./SubagentsPanel";

function Workspace() {
  const open = useAppStore(state => state.workspaceOpen);
  return <>
    <SubagentsMenu sessionId="root" project="talos" />
    {open && <SubagentsPanel sessionId="root" visible />}
  </>;
}

it("collapses Sides by default and opens a saved discussion without a creation action", async () => {
  const store = useAppStore.getState();
  store.setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "project" } }, true);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  api.subagents.mockResolvedValue({ data: [], nextCursor: null });
  api.artifacts.mockResolvedValue({ data: [], nextCursor: null });
  api.gitCheckout.mockResolvedValue({ checkout: null });
  const page = { data: ["Release", "Build", "Design", "Testing"].map(title => ({ side: { title }, subagent: { sessionId: title } })), nextCursor: null };
  render(<QueryClientProvider client={client}><SubagentsMenu sessionId="project" nodeId="local" /></QueryClientProvider>);
  const toggle = () => screen.findByRole("button", { name: "Sides", expanded: false });
  const overview = screen.getByRole("button", { name: "Session overview" });
  fireEvent.click(overview);
  fireEvent.click(await toggle());
  expect(await screen.findByText("No side chats yet")).toBeVisible();
  expect(screen.queryByRole("button", { name: "New side chat" })).toBeNull();
  api.subagents.mockImplementation(({ sides }) => Promise.resolve(sides ? page : { data: [], nextCursor: null }));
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
