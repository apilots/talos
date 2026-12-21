// @vitest-environment jsdom

import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { MemoryRouter, Route, Routes } from "react-router-dom";

import { i18n } from "@/shared/i18n/setup";
import { renderWithQueryClient as render } from "@/shared/test/query-wrapper";
import "@testing-library/jest-dom/vitest";
import { ChatSessionContent, ChatSessionPage } from "./ChatSessionPage";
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
const apiMocks = vi.hoisted(() => ({
  phase: undefined as AppProtocol.ManagedWorkerPhase | undefined,
  reserved: undefined as string | undefined,
  list: vi.fn(),
}));

vi.mock("@/shared/api/client", () => ({ getTalosClient: () => ({
  automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
  skills: { list: apiMocks.list },
}) }));

function renderSessionPage() {
  return render(
      <MemoryRouter initialEntries={["/sessions/sess-1"]}>
        <Routes>
          <Route element={<ChatSessionPage />} path="/sessions/:sessionId" />
        </Routes>
      </MemoryRouter>,
    );
}

describe("ChatSessionPage composer", () => {

  beforeEach(() => {
    Element.prototype.scrollIntoView = vi.fn();
    resetChatSessionPageMocks();
    apiMocks.phase = undefined;
    apiMocks.reserved = undefined;
    apiMocks.list.mockReset().mockResolvedValue({ data: ["goal", "loop"].map((name) => ({ name, scope: "system", enabled: true, read_only: true, path: `/actual-worker/${name}/SKILL.md` })) });

  });
  afterEach(() => { cleanup(); vi.restoreAllMocks(); });

  it.each([
    ["Agent conversation", { nodeId: "embedded", agentId: "reviewer" }],
    ["standard conversation", undefined],
  ])("aligns the %s composer container horizontally with the timeline", (_label, agentRef) => {
    const { container } = render(
      <MemoryRouter>
        <ChatSessionContent agentRef={agentRef} sessionId="sess-1" />
      </MemoryRouter>,
    );
    const timelinePanel = container.querySelector("#session-panel-conversation");
    const timelineContent = container.querySelector("[data-history-viewport] > div");
    const composerSlot = screen.getByTestId("chat-composer").parentElement;
    for (const panel of [timelinePanel, composerSlot?.parentElement]) {
      expect(panel).toHaveClass("sm:px-5");
      expect(panel).not.toHaveClass("pl-5");
    }
    for (const column of [timelineContent, composerSlot]) {
      expect(column).toHaveClass("mx-auto", "w-full", "max-w-[920px]", "px-4", "sm:px-7");
    }
  });

  it("rejects a retired Computer lookup instead of acknowledging an unsent message", async () => {
    mocks.draft = "Raw task";
    let release!: (value: { data: unknown[] }) => void;
    apiMocks.list.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
    const view = renderSessionPage();
    const props = mocks.composerProps as { onSend: (attachments: [], mode?: "goal" | "loop") => Promise<void> };
    const pending = props.onSend([], "goal");
    const observed = pending.then(() => "accepted", (error: unknown) => error instanceof DOMException ? error.name : "other-error");
    await waitFor(() => expect(apiMocks.list).toHaveBeenCalledOnce());
    mocks.session = { ...mocks.session as object, nodeId: "other-computer" };
    view.rerender(<MemoryRouter initialEntries={["/sessions/sess-1"]}><Routes><Route element={<ChatSessionPage />} path="/sessions/:sessionId" /></Routes></MemoryRouter>);
    await act(() => { release({ data: [{ name: "goal", scope: "system", enabled: true, read_only: true, path: "/actual-worker/goal/SKILL.md" }] });  return Promise.resolve(); });
    expect(await observed).toBe("AbortError");
    expect(mocks.sendTurn).not.toHaveBeenCalled();
  });

  it.each(["ready", "sleeping"] as const)("sends a Goal from a %s personal Talo deep link through Server admission", async (phase) => {
    mocks.session = { ...mocks.session as object, nodeId: "personal-talo" };
    apiMocks.phase = phase;
    mocks.draft = "Inspect CI";
    renderSessionPage();
    const props = mocks.composerProps as { onSend: (attachments: [], mode: "goal") => Promise<void> };
    await act(async () => { await props.onSend([], "goal"); });
    expect(mocks.sendTurn).toHaveBeenCalledExactlyOnceWith({ skillSelection: { name: "goal", path: "" } });
    expect(apiMocks.list).not.toHaveBeenCalled();
  });

  it.each([true, false])("sends to sleeping Talo before models load (first turn=%s)", async first => {
    apiMocks.reserved = "sess-1";
    apiMocks.phase = "sleeping";
    mocks.session = first ? undefined : { ...mocks.session as object, nodeId: "personal-talo" };
    mocks.sessionError = first ? sessionMissing() : undefined;
    mocks.realComposer = true;
    mocks.catalogPending = true;
    mocks.draft = "Inspect CI";
    renderSessionPage();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(mocks.sendTurn).toHaveBeenCalledOnce());
    if (first) expect(mocks.sendTurn).toHaveBeenCalledWith(expect.objectContaining({ nodeId: "personal-talo" }));
  });

  it("starts the exact sleeping conversation reserved by Server on a direct link", async () => {
    mocks.session = undefined;
    mocks.sessionError = sessionMissing();
    apiMocks.reserved = "sess-1";
    apiMocks.phase = "sleeping";
    mocks.draft = "5m Check CI";
    renderSessionPage();
    const props = mocks.composerProps as { onSend: (attachments: [], mode: "loop") => Promise<void> };
    await act(async () => { await props.onSend([], "loop"); });
    expect(mocks.sendTurn).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      nodeId: "personal-talo", skillSelection: { name: "loop", path: "" },
    }));
    expect(apiMocks.list).not.toHaveBeenCalled();
  });

  it.each([
    ["internalError", "会话加载失败。"],
    ["serviceUnavailable", "会话暂时不可用，请检查电脑连接后重试。"],
    ["conflict", "会话已更新，请重试。"],
  ] as const)("localizes %s and retries only the failed session read", async (code, message) => {
    mocks.session = undefined;
    mocks.sessionError = new TalosApiError({ code, message: "Worker read failed.", localization: null });
    await i18n.changeLanguage("zh-CN");
    try {
      renderSessionPage();
      expect(screen.getByRole("alert").textContent).toBe(message);
      fireEvent.click(screen.getByRole("button", { name: "立即重试" }));
      expect(mocks.refetchSession).toHaveBeenCalledOnce();
      expect(mocks.refetchHistory).not.toHaveBeenCalled();
    } finally {
      await act(() => i18n.changeLanguage("en"));
    }
  });

  it("shows history errors instead of the empty ready state", () => {
    mocks.sessionHistoryError = new Error("history parse failed");
    mocks.sessionHistoryIsSuccess = false;

    renderSessionPage();

    expect(screen.getByText("Session history failed to load.")).toBeTruthy();
    expect(screen.getByText("history parse failed")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Retry now" }));
    expect(mocks.refetchHistory).toHaveBeenCalledOnce();
    expect(mocks.refetchSession).not.toHaveBeenCalled();
    expect(screen.queryByText("This chat is ready.")).toBeNull();
  });

  it("resumes a deep-linked conversation when its metadata becomes available", async () => {
    const session = mocks.session;
    mocks.session = undefined;
    mocks.sessionError = new TalosApiError({ code: AppProtocol.ErrorCode.ServiceUnavailable, message: "Session unavailable.", localization: null });
    mocks.draft = "Resume this conversation";
    mocks.realComposer = true;
    const view = renderSessionPage();
    expect((screen.getByRole<HTMLButtonElement>("button", { name: "Send" })).disabled).toBe(true);

    mocks.session = session;
    mocks.sessionError = undefined;
    view.rerender(<MemoryRouter initialEntries={["/sessions/sess-1"]}><Routes><Route element={<ChatSessionPage />} path="/sessions/:sessionId" /></Routes></MemoryRouter>);
    fireEvent.keyDown(screen.getByRole("textbox"), { key: "Enter" });
    await waitFor(() => expect(mocks.sendTurn).toHaveBeenCalledOnce());
  });

});
function sessionMissing() {
  return new TalosApiError({ code: AppProtocol.ErrorCode.ResourceNotFound, message: "Session not found.", localization: null });
}

vi.mock("@/features/computers", () => ({
  useLocalComputer: () => ({}),
  TaloConsole: () => null,
  useProductScope: () => "test-scope",
  useComputer: (nodeId?: string) => ({ data: nodeId === "personal-talo"
    ? { available: apiMocks.phase === "ready", managedWorkerPhase: apiMocks.phase }
    : nodeId ? { available: true } : undefined }),
  useComputers: () => ({ selectedId: "embedded" }),
  useManagedWorkerStatus: () => ({ status: { data: { instance: {
    phase: apiMocks.phase, nodeId: "personal-talo", conversationSessionId: apiMocks.reserved,
  } } } }),
}));
