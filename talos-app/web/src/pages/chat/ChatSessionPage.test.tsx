// @vitest-environment jsdom

import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes } from "react-router-dom";

import "@/shared/i18n/setup";
import { renderWithQueryClient as render } from "@/shared/test/query-wrapper";
import { TalosApiError } from "@talos/sdk-browser";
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
const apiMocks = vi.hoisted(() => ({ node: "embedded", reserved: false, gitWorktree: vi.fn(), list: vi.fn(), files: vi.fn(), draftFiles: vi.fn() }));

vi.mock("@/shared/api/client", () => ({ getTalosClient: (owner?: { sessionId?: string }) => ({
  automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  fs: { gitWorktree: apiMocks.gitWorktree },
  skills: { list: apiMocks.list },
  files: { list: owner?.sessionId === "sess-1" ? apiMocks.files : apiMocks.draftFiles },
}) }));

function renderSessionPage(reserved = false) {
  apiMocks.reserved = reserved;
  if (reserved) mocks.sessionError = new TalosApiError({ code: "resourceNotFound", message: "Not materialized.", localization: null });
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
    apiMocks.node = "embedded";
    apiMocks.reserved = false;
    apiMocks.list.mockReset().mockResolvedValue({ data: ["goal", "loop"].map((name) => ({ name, scope: "system", enabled: true, read_only: true, path: `/actual-worker/${name}/SKILL.md` })) });
    mocks.setDraft.mockReset();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it.each(["standard", "talo"])("checks worktree status only for standard sessions (%s)", async (sessionKind) => {
    mocks.session = { ...mocks.session as object, sessionKind };
    apiMocks.gitWorktree.mockReset().mockResolvedValue({ checkout: null, unavailable: false, worktrees: [] });
    await act(async () => { renderSessionPage(); await Promise.resolve(); });
    expect(apiMocks.gitWorktree).toHaveBeenCalledTimes(sessionKind === "standard" ? 1 : 0);
  });

  it.each([true, false])("only offers model setup for an unconfigured Talo, missing=%s", (missing) => {
    mocks.session = undefined;
    mocks.realComposer = true;
    mocks.draft = "Run tests";
    mocks.catalogError = new TalosApiError({
      code: "providerUnavailable", message: "Provider unavailable.",
      localization: missing ? { type: "modelNotConfigured", provider: "anthropic", model: "missing" } : null,
    });
    renderSessionPage(true);
    if (missing) expect(screen.queryByText("This chat is ready.")).toBeNull();
    expect(Boolean(screen.queryByRole("button", { name: "Set up a model" }))).toBe(missing);
    expect(screen.getByRole("button", { name: "Send" }).hasAttribute("disabled")).toBe(missing);
  });

  it.each(["saved", "unsaved"] as const)("selects attachments for a %s session reached via its Server conversation URL", async (kind) => {
    if (kind === "unsaved") mocks.session = undefined;
    mocks.realComposer = true;
    apiMocks.files.mockReset().mockResolvedValue({ data: [], nextCursor: null });
    apiMocks.draftFiles.mockReset().mockResolvedValue({ data: [], nextCursor: null });
    renderSessionPage(kind === "unsaved");

    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(screen.getByRole("button", { name: "Choose an existing file" }));

    await waitFor(() => expect(apiMocks.files).toHaveBeenCalledWith({ limit: 100 }));
  });

  it("patches reasoning on the bound Agent without switching its Provider", () => {
    const modelSelection = { modelRef: { provider: "fixture", id: "a" }, reasoningEffort: "light" as const, agentOptions: {} };
    mocks.session = { ...mocks.session as object, agentId: "reviewer", modelSelection };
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
    expect(mocks.catalog).toHaveBeenCalledWith("embedded", "reviewer");
    expect(mocks.composerProps).toMatchObject({ supportedAttachmentKinds: ["file"] });
    act(() => (mocks.composerProps as { onReasoningLevelChange: (level: string) => void }).onReasoningLevelChange("high"));
    expect(mocks.mutateModel).toHaveBeenCalledWith({ ...modelSelection, reasoningEffort: "high" }, expect.anything());
  });

  it("reopens an ordinary ACP session with its bound catalog and no Provider selector", () => {
    const modelSelection = { modelRef: { provider: "codex", id: "one" }, reasoningEffort: null, agentOptions: {} };
    mocks.session = { ...mocks.session as object, agentId: "session-provider-codex", modelSelection };
    const models = ["one", "two"].map(id => ({
      id, name: id, provider: "codex",
      request_parameters: {}, context_window: 8192, reasoning: false, reasoning_effort: "medium" as const,
      speed: "standard" as const, input: ["text" as const], cost: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
      selection_capabilities: { reasoning: "none" as const, reasoning_efforts: [], fast: false, default_fast: false, default_reasoning_effort: null },
    }));
    mocks.catalog.mockReturnValue({ models, defaultModelSelection: modelSelection });
    renderSessionPage();
    expect(mocks.catalog).toHaveBeenCalledWith("embedded", "session-provider-codex");
    expect(mocks.composerProps).toMatchObject({ selectedModel: "codex:one" });
    const composer = mocks.composerProps as { agentProviderPicker?: unknown; onModelChange: (key: string) => void };
    expect(composer.agentProviderPicker).toBeUndefined();
    act(() => composer.onModelChange("codex:two"));
    expect(mocks.mutateModel).toHaveBeenCalledWith({
      ...modelSelection, modelRef: { provider: "codex", id: "two" },
    }, expect.anything());
  });

  it("keeps model and project changes local before the session exists", () => {
    mocks.session = undefined;

    renderSessionPage(true);

    expect(screen.getByTestId("chat-composer").getAttribute("data-disabled")).toBe("false");
    fireEvent.click(screen.getByRole("button", { name: "Model" }));
    fireEvent.click(screen.getByRole("button", { name: "Project" }));

    expect(mocks.mutateModel).not.toHaveBeenCalled();
  });

  it("keeps permission changes local before the session exists", async () => {
    mocks.session = undefined;
    mocks.sendTurn.mockResolvedValue(undefined);
    renderSessionPage(true);

    expect((mocks.composerProps as {
      permissionMode?: string;
      permissionModeDisabled?: boolean;
    })).toMatchObject({
      permissionMode: null,
      defaultPermissionMode: "fullAccess",
      permissionModeDisabled: false,
    });

    act(() => {
      (mocks.composerProps as {
        onPermissionModeChange: (mode: "approveForMe") => void;
      }).onPermissionModeChange("approveForMe");
    });
    expect((mocks.composerProps as { permissionMode?: string }).permissionMode).toBe("approveForMe");
    expect(mocks.mutatePermissionMode).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(mocks.sendTurn).toHaveBeenCalledWith(expect.objectContaining({
      userPermissionMode: "approveForMe",
    })));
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

  it("follows the worker default until the user explicitly pins the same mode", () => {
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

  it("shows history errors instead of the empty ready state", () => {
    mocks.sessionHistoryError = new Error("history parse failed");
    mocks.sessionHistoryIsSuccess = false;

    renderSessionPage();

    expect(screen.getByText("Session history failed to load.")).toBeTruthy();
    expect(screen.getByText("history parse failed")).toBeTruthy();
    expect(screen.queryByText("This chat is ready.")).toBeNull();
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

vi.mock("@/features/computers", () => ({ useLocalComputer: () => ({}), TaloConsole: () => null, useManagedWorkerStatus: () => ({ status: { data: { instance: apiMocks.reserved ? { nodeId: "embedded", conversationSessionId: "sess-1", phase: "ready" } : undefined } } }), useComputers: () => ({ selectedId: apiMocks.node, select: vi.fn() }), useProductScope: () => "test-scope", useComputer: () => ({ data: { available: true } }) }));
