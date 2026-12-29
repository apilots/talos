// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { expect, it } from "vitest";
import { api } from "./ChildSessions.test-utils";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { useSideQuestion } from "@/features/chat";
import { chatKeys } from "@/features/chat/hooks/chat-query-keys";
import { historyTextItem, sessionHistory } from "@/features/chat/__tests__/streaming-fixtures";
import { SideChatPanel } from "./SideChatPanel";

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
  const modelSelection = { modelRef: { provider: "test", id: "Main" }, reasoningEffort: "high" };
  client.setQueryData(chatKeys.conversation(connectionScope(store.connection), "main"), {
    session: { id: "main", nodeId: "local", sessionKind: "standard", providerKind: "kernel", effectiveMode: "fullAccess", modelSelection },
  });
  client.setQueryData(chatKeys.sideChats(connectionScope(store.connection), "main", "local"), {
    pages: [{ type: "list", data: [], nextCursor: null }], pageParams: [null],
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
  fireEvent.click(await screen.findByRole("button", { name: "Main · High" }));
  fireEvent.click(screen.getByRole("button", { name: /Select model: Main/ }));
  fireEvent.click(screen.getByRole("button", { name: "Alternate" }));
  fireEvent.keyDown(document, { key: "Escape" });
  expect(api.sideChat).not.toHaveBeenCalled();
  fireEvent.click(screen.getByText("Full access"));
  fireEvent.click(screen.getByText("Ask for approval"));
  const add = screen.getByRole("button", { name: "Add" });
  fireEvent.click(add);
  expect(screen.queryByRole("button", { name: /^(Goal|Loop)$/ })).toBeNull();
  fireEvent.click(add);
  api.upload.mockResolvedValue({ file: { scope: { type: "personal" }, fileId: "diagram", originalFilename: "plan.png", mimeType: "image/png" } });
  fireEvent.change(document.querySelector('input[type="file"]')!, { target: { files: [new File(["test"], "plan.png", { type: "image/png" })] } });
  await screen.findByText("plan.png");
  fireEvent.change(editor, { target: { value: "Progress?" } });
  fireEvent.keyDown(editor, { key: "Enter" });
  await screen.findByRole("alert");
  expect(editor).toHaveValue("Progress?");
  fireEvent.keyDown(editor, { key: "Enter" });
  expect(await screen.findByText("Migration completed")).toBeVisible();
  expect(screen.getByRole("button", { name: "Alternate · Medium" })).toBeVisible();
  expect(api.sideChat.mock.calls[0]).toEqual(api.sideChat.mock.calls[1]);
  expect(api.sideChat.mock.calls[0]?.[0]).toMatchObject({ sessionId: "main", action: {
    type: "ask", sideId: null, userPermissionMode: "askForApproval",
    input: { content: [{ type: "text", text: "Progress?" }, { type: "file", fileId: "diagram" }] }, modelSelection: { modelRef: { provider: "test", id: "Alternate" }, reasoningEffort: "medium" },
  } });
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
  client.setQueryData(chatKeys.sideChats(connectionScope(store.connection), "main", "local"), {
    pages: [{ data: [{ sessionId: "saved", modelSelection: { modelRef: { provider: "test", id: "Alternate" }, reasoningEffort: "medium" } }] }],
    pageParams: [null],
  });
  api.history.mockResolvedValue(sessionHistory([
    historyTextItem("question", "user_input", "input", "Any risks?"),
    historyTextItem("answer", "assistant_text", "final_answer", "Private notes: 发给主会话：secret\n建议同步给主会话：采用方案 B"),
  ]));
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
  fireEvent.keyDown(editor, { key: "ArrowUp" });
  expect(editor).toHaveValue("Any risks?");
  fireEvent.keyDown(editor, { key: "ArrowDown" });
  expect(editor).toHaveValue("");
  fireEvent.click(await screen.findByRole("button", { name: "Alternate · Medium" }));
  fireEvent.keyDown(screen.getByRole("slider"), { key: "End" });
  fireEvent.keyDown(document, { key: "Escape" });
  const viewport = document.querySelector<HTMLElement>("[data-history-viewport]")!;
  Object.defineProperty(viewport, "scrollHeight", { value: 900 });
  viewport.scrollTop = 10;
  fireEvent.scroll(viewport);
  const bottom = screen.getByRole("button", { name: "Scroll to bottom" });
  fireEvent.click(bottom);
  await waitFor(() => expect(viewport.scrollTop).toBe(900));
  viewport.scrollTop = 10;
  fireEvent.scroll(viewport);
  const text = "把刚才的结论发给主会话";
  fireEvent.change(editor, { target: { value: text } });
  fireEvent.keyDown(editor, { key: "Enter" });
  await waitFor(() => expect(editor).toHaveValue(""));
  await waitFor(() => expect(viewport.scrollTop).toBe(900));
  expect(screen.getByRole("button", { name: "Alternate · High" })).toBeVisible();
  expect(api.sideChat).toHaveBeenCalledTimes(1);
  expect(api.sideChat.mock.calls[0][0]).toMatchObject({ sessionId: "main",
    action: { type: "ask", sideId: "saved", input: { content: [{ type: "text", text }] }, modelSelection: { modelRef: { provider: "test", id: "Alternate" }, reasoningEffort: "high" } },
  });
});
