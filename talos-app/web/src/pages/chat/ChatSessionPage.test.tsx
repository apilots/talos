// @vitest-environment jsdom

import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router-dom";

import "@/shared/i18n/setup";
import { renderWithQueryClient as render } from "@/shared/test/query-wrapper";
import { SwarmProvider } from "@/features/swarm";
import { ChatSessionPage } from "./ChatSessionPage";
import { getChatSessionPageMocks, resetChatSessionPageMocks } from "./ChatSessionPage.test-support";

vi.mock("@/features/automation/useSessionAutomation", () => ({
  useSessionAutomation: () => ({ tasks: [], commands: [], execute: vi.fn(), refresh: vi.fn(), command: vi.fn(), setEditing: vi.fn(), pending: false }),
}));

vi.mock("@/features/chat", async (importOriginal) => {
  const support = await import("./ChatSessionPage.test-support");
  return support.createChatFeatureMock(importOriginal);
});
vi.mock("@/shared/store/app-store", async () => {
  const support = await import("./ChatSessionPage.test-support");
  return support.createAppStoreMock();
});

const mocks = getChatSessionPageMocks();
const swarm = vi.hoisted(() => ({ start: vi.fn(), list: vi.fn() }));
const apiMocks = vi.hoisted(() => ({ node: "local", gitWorktree: vi.fn(), list: vi.fn(), files: vi.fn(), draftFiles: vi.fn() }));

vi.mock("@/shared/api/client", () => ({ getTalosClient: (owner?: { sessionId?: string }) => ({
  capabilities: { read: () => Promise.resolve({ swarm: true }) }, swarm,
  automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  fs: { gitWorktree: apiMocks.gitWorktree },
  skills: { list: apiMocks.list },
  files: { list: owner?.sessionId === "sess-1" ? apiMocks.files : apiMocks.draftFiles },
}) }));

function renderSessionPage() {
  return render(sessionPage());
}

function sessionPage() {
  return <MemoryRouter initialEntries={["/sessions/sess-1"]}>
    <Routes><Route element={<ChatSessionPage />} path="/sessions/:sessionId" /></Routes>
  </MemoryRouter>;
}

describe("ChatSessionPage", () => {

  beforeEach(() => {
    Element.prototype.scrollIntoView = vi.fn();
    resetChatSessionPageMocks();
    apiMocks.node = "local";
    apiMocks.list.mockReset().mockResolvedValue({ data: ["goal", "loop"].map((name) => ({ name, scope: "system", enabled: true, read_only: true, path: `/actual-computer/${name}/SKILL.md` })) });
    mocks.setDraft.mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it.each(["", "Audit dependencies"])("routes explicit /swarm %s to the Session workspace without a Turn", async objective => {
    mocks.realComposer = true;
    mocks.draft = (`/swarm ${objective}`).trim();
    mocks.session = { ...mocks.session as object, sessionKind: "standard" };
    swarm.list.mockReset().mockResolvedValue({ tasks: [], enabled: true });
    swarm.start.mockReset().mockResolvedValue({
      taskId: "task", objective, revision: { objectiveRevision: 1, planRevision: 0 },
      reservations: [], progress: [], status: "pendingConfirmation", plan: { members: [], successCriteria: [], costWarning: "" }, latestSeq: 0,
    });
    apiMocks.gitWorktree.mockResolvedValue({ checkout: null, unavailable: false, worktrees: [] });
    apiMocks.files.mockResolvedValue({ data: [], nextCursor: null });
    render(<SwarmProvider sessionId="sess-1" nodeId="local">{sessionPage()}</SwarmProvider>);
    await waitFor(() => expect(typeof (mocks.composerProps as { onSwarm?: unknown }).onSwarm).toBe("function"));
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
    await waitFor(() => expect(mocks.openWindow).toHaveBeenCalledWith({
      kind: "swarm", sessionId: "sess-1", ...(objective ? { swarmId: "task" } : { create: true }),
    }));
    expect(swarm.start).toHaveBeenCalledTimes(objective ? 1 : 0);
    if (objective) expect(swarm.start).toHaveBeenCalledWith({
      sessionId: "sess-1", objective, clientRequestId: expect.any(String) as unknown,
    });
    expect(mocks.sendTurn).not.toHaveBeenCalled();
    expect(mocks.setDraft).toHaveBeenCalledWith("");
  });

  it("checks worktree status for standard sessions", async () => {
    mocks.session = { ...mocks.session as object, sessionKind: "standard" };
    apiMocks.gitWorktree.mockReset().mockResolvedValue({ checkout: null, unavailable: false, worktrees: [] });
    await act(async () => { renderSessionPage(); await Promise.resolve(); });
    expect(apiMocks.gitWorktree).toHaveBeenCalledTimes(1);
  });

  it.each(["Remove worktree", "Cancel"])("handles %s through the owner dock without an active Turn", async (choice) => {
    mocks.session = { ...mocks.session as object, sessionKind: "standard" };
    const empty = { checkout: null, unavailable: false, worktrees: [] };
    apiMocks.gitWorktree.mockReset().mockResolvedValueOnce({ ...empty, removal: {
      operationId: "op-1", checkout: "/repo/linked", branch: "task", head: "1234",
      mergedInto: "refs/heads/main", mergeCommit: "5678", state: "pendingApproval",
    } }).mockResolvedValue(empty);
    renderSessionPage();
    expect((await screen.findByText(/\/repo\/linked/)).textContent).toContain("refs/heads/main");
    fireEvent.click(screen.getByRole("button", { name: choice }));
    const response = choice === "Cancel" ? { type: "cancelled" } : { type: "selectedOption", optionId: "remove" };
    await waitFor(() => expect(apiMocks.gitWorktree).toHaveBeenLastCalledWith({
      action: "respondRemoval", sessionId: "sess-1", operationId: "op-1", response: { type: "externalPermission", response },
    }));
    await waitFor(() => expect(screen.queryByText(/\/repo\/linked/)).toBeNull());
    expect(mocks.sendTurn).not.toHaveBeenCalled();
  });

  it("selects attachments for a saved session reached via its Server conversation URL", async () => {
    mocks.realComposer = true;
    apiMocks.files.mockReset().mockResolvedValue({ data: [], nextCursor: null });
    apiMocks.draftFiles.mockReset().mockResolvedValue({ data: [], nextCursor: null });
    renderSessionPage();

    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(screen.getByRole("button", { name: "Choose an existing file" }));

    await waitFor(() => expect(apiMocks.files).toHaveBeenCalledWith({ limit: 100 }));
  });

  it("patches reasoning on the bound Agent without switching its Provider", () => {
    const modelSelection = { modelRef: { provider: "fixture", id: "a" }, reasoningEffort: "light" as const, agentOptions: {} };
    mocks.session = { ...mocks.session as object, boundAgentId: "reviewer", providerKind: "kernel", modelSelection };
    mocks.catalog.mockReturnValue({
      models: [{ provider: "fixture", id: "a", name: "Alpha",
        request_parameters: {}, context_window: 8192, reasoning: true, reasoning_effort: "light",
        speed: "standard", input: ["text"], cost: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
        selection_capabilities: {
          fast: false, default_fast: false, reasoning: "effort", reasoning_efforts: ["light", "high"], default_reasoning_effort: "light",
        },
      }], agentInput: ["text", "file"], defaultModelSelection: modelSelection,
    });
    renderSessionPage();
    expect(mocks.catalog).toHaveBeenCalledWith("local", "reviewer", undefined);
    expect(mocks.composerProps).toMatchObject({ supportedAttachmentKinds: ["file"] });
    act(() => (mocks.composerProps as { onReasoningLevelChange: (level: string) => void }).onReasoningLevelChange("high"));
    expect(mocks.mutateModel).toHaveBeenCalledWith({ ...modelSelection, reasoningEffort: "high" }, expect.anything());
  });

  it("reopens an ordinary ACP session with its bound catalog and no Provider selector", () => {
    const modelSelection = { modelRef: { provider: "codex", id: "one" }, reasoningEffort: null, agentOptions: {} };
    mocks.session = { ...mocks.session as object, providerKind: "codex", boundAgentId: null, modelSelection };
    const models = ["one", "two"].map(id => ({
      id, name: id, provider: "codex",
      request_parameters: {}, context_window: 8192, reasoning: false, reasoning_effort: "medium" as const,
      speed: "standard" as const, input: ["text" as const], cost: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
      selection_capabilities: { reasoning: "none" as const, reasoning_efforts: [], fast: false, default_fast: false, default_reasoning_effort: null },
    }));
    mocks.catalog.mockReturnValue({ models, defaultModelSelection: modelSelection });
    renderSessionPage();
    expect(mocks.catalog).toHaveBeenCalledWith("local", undefined, "codex");
    expect(mocks.composerProps).toMatchObject({ selectedModel: "codex:one" });
    const composer = mocks.composerProps as { agentProviderPicker?: unknown; onModelChange: (key: string) => void };
    expect(composer.agentProviderPicker).toBeUndefined();
    act(() => composer.onModelChange("codex:two"));
    expect(mocks.mutateModel).toHaveBeenCalledWith({
      ...modelSelection, modelRef: { provider: "codex", id: "two" },
    }, expect.anything());
  });

  it.each([
    ["Full access", "fullAccess"],
    ["Default · Full access", null],
  ] as const)("requires confirmation before selecting %s", (name, mode) => {
    mocks.realComposer = true;
    mocks.session = { ...mocks.session as object, effectiveMode: "askForApproval" };
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
    renderSessionPage();
    function choose() {
      fireEvent.click(screen.getByRole("button", { name: "Ask for approval" }));
      fireEvent.click(screen.getByRole("button", { name: new RegExp("^" + name) }));
    }
    choose();
    expect(confirm).toHaveBeenCalledOnce();
    expect(mocks.mutatePermissionMode).not.toHaveBeenCalled();
    confirm.mockReturnValue(true);
    choose();
    expect(mocks.mutatePermissionMode).toHaveBeenCalledWith(mode);
  });

  it("can select the only mapped mode and return to an unmapped native default", () => {
    mocks.realComposer = true;
    mocks.catalog.mockReturnValue({
      models: [], permissionModes: ["askForApproval"],
      defaultModelSelection: { modelRef: { provider: "fixture", id: "" }, reasoningEffort: null, agentOptions: {} },
    });
    const view = renderSessionPage();
    fireEvent.click(screen.getByRole("button", { name: "Agent access" }));
    fireEvent.click(screen.getByRole("button", { name: /^Ask for approval/ }));
    expect(mocks.mutatePermissionMode).toHaveBeenCalledWith("askForApproval");

    mocks.session = { ...mocks.session as object, effectiveMode: "askForApproval" };
    view.rerender(sessionPage());
    fireEvent.click(screen.getByRole("button", { name: "Ask for approval" }));
    fireEvent.click(screen.getByRole("button", { name: "Use provider default" }));
    expect(mocks.mutatePermissionMode).toHaveBeenLastCalledWith(null);
  });

  it("keeps fixed access read-only even when the session explicitly saved that mode", () => {
    mocks.realComposer = true;
    mocks.session = { ...mocks.session as object, effectiveMode: "fullAccess" };
    mocks.catalog.mockReturnValue({
      models: [], permissionModes: ["fullAccess"], defaultPermissionMode: "fullAccess",
      defaultModelSelection: { modelRef: { provider: "pi", id: "" }, reasoningEffort: null, agentOptions: {} },
    });
    renderSessionPage();
    expect(screen.getByText("Full access")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Full access" })).toBeNull();
  });

  it("can only clear a stale override when the native catalog maps no permissions", () => {
    mocks.realComposer = true;
    mocks.session = { ...mocks.session as object, effectiveMode: "askForApproval" };
    mocks.catalog.mockReturnValue({
      models: [],
      defaultModelSelection: { modelRef: { provider: "fixture", id: "" }, reasoningEffort: null, agentOptions: {} },
    });
    renderSessionPage();
    fireEvent.click(screen.getByRole("button", { name: "Ask for approval" }));
    expect(screen.getByRole("button", { name: /^Full access/ })).toHaveProperty("disabled", true);
    expect(screen.getByRole("button", { name: /^Approve for me/ })).toHaveProperty("disabled", true);
    fireEvent.click(screen.getByRole("button", { name: "Use provider default" }));
    expect(mocks.mutatePermissionMode).toHaveBeenCalledWith(null);
  });

  it("follows the computer default until the user explicitly pins the same mode", () => {
    mocks.realComposer = true;
    const view = renderSessionPage();
    expect(screen.getByRole("button", { name: "Default · Full access" })).toBeTruthy();
    mocks.catalog.mockReturnValue({
      models: [], defaultPermissionMode: "askForApproval",
      defaultModelSelection: { modelRef: { provider: "mock", id: "model-1" }, reasoningEffort: null },
    });
    view.rerender(sessionPage());
    expect(mocks.mutatePermissionMode).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Default · Ask for approval" }));
    fireEvent.click(screen.getByRole("button", { name: /^Ask for approval/ }));
    expect(mocks.mutatePermissionMode).toHaveBeenCalledWith("askForApproval");
  });

  it("uses the persisted effective mode after the session loads", () => {
    mocks.session = undefined;
    const view = render(sessionPage());

    expect(mocks.composerProps).toMatchObject({ permissionMode: null });

    mocks.session = {
      effectiveMode: "approveForMe",
      messageCount: 1,
      modelSelection: {
        modelRef: { provider: "mock", id: "model-1" },
        reasoningEffort: null,
      },
      projectId: null,
      title: "Session 1",
    };
    view.rerender(sessionPage());

    expect((mocks.composerProps as { permissionMode?: string }).permissionMode).toBe(
      "approveForMe",
    );
  });

  it("submits an explicit reasoning effort through model selection", () => {
    renderSessionPage();

    fireEvent.click(screen.getByRole("button", { name: "Reasoning" }));

    expect(mocks.mutateModel).toHaveBeenCalledWith(
      {
        modelRef: { provider: "mock", id: "model-1" },
        reasoningEffort: "high",
      },
      expect.objectContaining({ onError: expect.any(Function) as unknown, onSuccess: expect.any(Function) as unknown }),
    );
  });

  it("shows the empty ready state after history loads successfully with no blocks", () => {
    renderSessionPage();

    expect(screen.getByText("This chat is ready.")).toBeTruthy();
    expect(screen.queryByText("Session history failed to load.")).toBeNull();
  });

  it("renders pending user actions in UserActionDock above ChatComposer outside the timeline", () => {
    mocks.activeTurnId = "turn-1";
    mocks.pendingUserAction = {
      actionId: "action-dock-1",
      callId: "call-1",
      itemId: "item-1",
      state: "pending",
      params: {
        type: "question",
        params: {
          header: "Strategy",
          question: "Which deploy path should we use?",
          options: [{ id: "canary", label: "Canary rollout", description: "10% first" }],
        },
      },
    };

    const { container } = renderSessionPage();
    const dock = container.querySelector('[data-user-action-dock="question"]');
    const timeline = container.querySelector("[data-history-viewport]");
    const composer = screen.getByTestId("chat-composer");

    expect(dock).toBeTruthy();
    if (!dock) throw new Error("expected question dock");
    expect(timeline?.contains(dock)).toBe(false);
    expect(dock.compareDocumentPosition(composer) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /Canary rollout/ }));
    expect(mocks.submitUserAction).toHaveBeenCalledWith({
      turnId: "turn-1",
      actionId: "action-dock-1",
      response: { type: "question", response: { type: "selectedOption", optionId: "canary" } },
    });
  });
});

vi.mock("@/features/computers", () => ({ useLocalComputer: () => ({}), useComputers: () => ({ selectedId: apiMocks.node, select: vi.fn() }), useProductScope: () => "test-scope", useComputer: () => ({ data: { available: true } }) }));
