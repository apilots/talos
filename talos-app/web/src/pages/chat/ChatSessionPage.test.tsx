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
const apiMocks = vi.hoisted(() => ({ node: "embedded", reserved: false, list: vi.fn(), files: vi.fn(), draftFiles: vi.fn() }));

vi.mock("@/shared/api/client", () => ({ getTalosClient: (owner?: { sessionId?: string }) => ({
  automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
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

  it("patches the bound Session without replacing native settings with catalog defaults", () => {
    mocks.realComposer = true;
    const modelSelection = { modelRef: { provider: "fixture", id: "" }, reasoningEffort: null, agentOptions: { mode: "deep" } };
    mocks.session = { ...mocks.session as object, agentId: "reviewer", modelSelection };
    mocks.catalog.mockReturnValue({
      models: [], agentInput: ["text", "file"], defaultModelSelection: { ...modelSelection, agentOptions: {} },
      agentOptions: [{ id: "fast", name: "Fast", description: null, current: false, category: null, choices: [] }],
    });
    renderSessionPage();
    expect(mocks.catalog).toHaveBeenCalledWith("embedded", "reviewer");
    expect(mocks.mutateModel).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: /^(Ask for approval|Approve for me|Full access)$/ })).toBeNull();
    expect(mocks.composerProps).toMatchObject({ supportedAttachmentKinds: ["file"] });
    fireEvent.click(screen.getByRole("button", { name: "Provider default" }));
    fireEvent.click(screen.getByRole("button", { name: "Fast Off" }));
    expect(mocks.mutateModel).toHaveBeenCalledWith({ ...modelSelection, agentOptions: { mode: "deep", fast: true } }, expect.anything());
  });

  it("lets the user clear saved overrides even when the provider withdrew all options", () => {
    mocks.realComposer = true;
    const fallback = { modelRef: { provider: "fixture", id: "" }, reasoningEffort: null, agentOptions: {} };
    const modelSelection = { ...fallback, modelRef: { provider: "fixture", id: "retired" }, agentOptions: { mode: "old" } };
    mocks.session = { ...mocks.session as object, agentId: "reviewer", modelSelection };
    mocks.catalog.mockReturnValue({ models: [], defaultModelSelection: fallback });
    renderSessionPage();
    expect(mocks.mutateModel).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "retired" }));
    fireEvent.click(screen.getByRole("button", { name: "Use provider default" }));
    expect(mocks.mutateModel).toHaveBeenCalledWith(fallback, expect.anything());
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
});

vi.mock("@/features/computers", () => ({ useLocalComputer: () => ({}), TaloConsole: () => null, useManagedWorkerStatus: () => ({ status: { data: { instance: apiMocks.reserved ? { nodeId: "embedded", conversationSessionId: "sess-1", phase: "ready" } : undefined } } }), useComputers: () => ({ selectedId: apiMocks.node, select: vi.fn() }), useProductScope: () => "test-scope", useComputer: () => ({ data: { available: true } }) }));
