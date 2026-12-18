// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import type { AppProtocol, SessionInfo } from "@talos/sdk-browser";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { useChatSessionComposer } from "./useChatSessionComposer";

const swarmApi = vi.hoisted(() => ({
  list: vi.fn(),
  start: vi.fn(),
  resume: vi.fn(),
}));

vi.mock("@/shared/api/client", async (original) => ({
  ...(await original<typeof import("@/shared/api/client")>()),
  getTalosClient: () =>
    Promise.resolve({
      swarms: swarmApi,
      automation: { commandCatalog: vi.fn().mockResolvedValue({ data: [] }) },
    }),
}));

vi.mock("@/features/automation", () => ({
  useSessionAutomation: () => ({ tasks: [], commands: [], execute: vi.fn(), refresh: vi.fn(), command: vi.fn(), setEditing: vi.fn(), pending: false }),
  prepareAutomationMessage: vi.fn(),
  automationRequestError: vi.fn(),
}));

afterEach(() => {
  cleanup();
  swarmApi.list.mockReset();
  swarmApi.start.mockReset();
  swarmApi.resume.mockReset();
});

const baseSwarm: AppProtocol.SwarmSummary = {
  swarmId: "sw-99",
  coordinatorSessionId: "sess-1",
  title: "Refactor auth",
  objective: "Refactor auth module in parallel",
  status: "pendingConfirmation",
  planConfirmed: false,
  planPreview: null,
  maxConcurrency: 4,
  budget: null,
  latestSeq: 0,
  coordinatorLastReadSeq: 0,
  lastBoardAt: null,
  createdAt: 1,
  closedAt: null,
};

function setupComposer(draft: string) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const invalidateSpy = vi.spyOn(queryClient, "invalidateQueries");
  useAppStore.getState().setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "sess-1" } }, false);
  const setDraft = vi.fn();
  const sendTurn = vi.fn();
  const session = {
    id: "sess-1",
    nodeId: "embedded",
    sessionKind: "standard",
    title: "Root",
    userId: "u-1",
    sourceType: "http",
    sourceProvider: "http",
    modelSelection: { modelRef: { provider: "openai", id: "gpt-5" }, reasoningEffort: "medium" },
    effectiveMode: null,
    createdAt: 1,
    lastActivity: 1,
    messageCount: 0,
    usage: { tokens: { input_tokens: 0, output_tokens: 0, total_tokens: 0 }, context: null },
    projectId: null,
    currentDirectory: null,
    pinned: false,
  } as SessionInfo;

  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
  );

  const hook = renderHook(
    () =>
      useChatSessionComposer({
        chat: {
          draft,
          setDraft,
          sendTurn,
          isStreaming: false,
          isCancelling: false,
          restartTimeline: vi.fn(),
          contextCompaction: undefined,
          setCompactionObservationActive: vi.fn(),
          inputHistory: undefined,
          messageQueue: {
            queue: undefined,
            delete: vi.fn(),
            reorder: vi.fn(),
            start: vi.fn(),
            steer: vi.fn(),
            update: vi.fn(),
          },
          automationTurn: undefined,
          pendingUserAction: undefined,
          stopResponse: vi.fn(),
        } as unknown as Parameters<typeof useChatSessionComposer>[0]["chat"],
        projectsView: {
          activeProjectId: "__unbound_project__",
          projects: [],
          setActiveProjectId: vi.fn(),
        } as unknown as Parameters<typeof useChatSessionComposer>[0]["projectsView"],
        session,
        sessionId: "sess-1",
        nodeId: "embedded",
        managedTalo: false,
        canSend: true,
        stageOfflineAttachments: false,
      }),
    { wrapper },
  );

  return { ...hook, setDraft, sendTurn, invalidateSpy };
}

describe("useChatSessionComposer /swarm shortcut", () => {
  it("starts a new Swarm when no reusable swarm exists", async () => {
    swarmApi.list.mockResolvedValue({ swarms: [] });
    swarmApi.start.mockResolvedValue({ swarm: baseSwarm });
    const { result, setDraft, sendTurn, invalidateSpy } = setupComposer("/swarm Refactor auth module in parallel");

    await act(async () => {
      await result.current.props.onSend([]);
    });

    await waitFor(() =>
      expect(swarmApi.start).toHaveBeenCalledWith(
        expect.objectContaining({
          coordinatorSessionId: "sess-1",
          objective: "Refactor auth module in parallel",
        }),
      ),
    );
    expect(swarmApi.resume).not.toHaveBeenCalled();
    expect(sendTurn).toHaveBeenCalledWith(
      {},
      expect.stringContaining("Swarm `sw-99` is pending confirmation for objective: Refactor auth module in parallel"),
    );
    expect(invalidateSpy).toHaveBeenCalled();
    expect(setDraft).toHaveBeenCalledWith("");
    expect(
      useAppStore.getState().workspaceWindows.some(
        (win) => win.kind === "swarm" && win.sessionId === "sess-1" && win.swarmId === "sw-99",
      ),
    ).toBe(true);
  });

  it("reuses existing active/terminal swarm via resume on /swarm <objective>", async () => {
    const completed: AppProtocol.SwarmSummary = { ...baseSwarm, swarmId: "sw-prev", status: "completed", planConfirmed: true };
    swarmApi.list.mockResolvedValue({ swarms: [completed] });
    swarmApi.resume.mockResolvedValue({
      swarm: { ...completed, status: "active", objective: "Round 2 audit" },
      resumedSeq: 4,
      standingMembers: ["worker-a"],
    });
    const { result, setDraft, sendTurn, invalidateSpy } = setupComposer("/swarm Round 2 audit");

    await act(async () => {
      await result.current.props.onSend([]);
    });

    await waitFor(() =>
      expect(swarmApi.resume).toHaveBeenCalledWith(
        expect.objectContaining({ swarmId: "sw-prev", objective: "Round 2 audit" }),
      ),
    );
    expect(swarmApi.start).not.toHaveBeenCalled();
    expect(sendTurn).toHaveBeenCalledWith(
      {},
      expect.stringContaining("Swarm `sw-prev` resumed on existing board (#4) for new turn objective: Round 2 audit"),
    );
    expect(invalidateSpy).toHaveBeenCalled();
    expect(setDraft).toHaveBeenCalledWith("");
    expect(
      useAppStore.getState().workspaceWindows.some(
        (win) => win.kind === "swarm" && win.sessionId === "sess-1" && win.swarmId === "sw-prev",
      ),
    ).toBe(true);
  });

  it("forces a fresh Swarm via start on /swarm new <objective> even when reusable swarm exists", async () => {
    swarmApi.start.mockResolvedValue({ swarm: { ...baseSwarm, swarmId: "sw-fresh" } });
    const { result, setDraft, sendTurn } = setupComposer("/swarm new Independent investigation");

    await act(async () => {
      await result.current.props.onSend([]);
    });

    await waitFor(() =>
      expect(swarmApi.start).toHaveBeenCalledWith(
        expect.objectContaining({
          coordinatorSessionId: "sess-1",
          objective: "Independent investigation",
        }),
      ),
    );
    expect(swarmApi.list).not.toHaveBeenCalled();
    expect(swarmApi.resume).not.toHaveBeenCalled();
    expect(sendTurn).toHaveBeenCalledWith(
      {},
      expect.stringContaining("Swarm `sw-fresh` is pending confirmation for objective: Independent investigation"),
    );
    expect(setDraft).toHaveBeenCalledWith("");
  });

  it("prefers an older live/active swarm over a newer completed swarm on /swarm <objective>", async () => {
    const newerCompleted: AppProtocol.SwarmSummary = {
      ...baseSwarm,
      swarmId: "sw-newer",
      status: "completed",
      planConfirmed: true,
      createdAt: 200,
    };
    const olderActive: AppProtocol.SwarmSummary = {
      ...baseSwarm,
      swarmId: "sw-older-live",
      status: "active",
      planConfirmed: true,
      createdAt: 100,
    };
    swarmApi.list.mockResolvedValue({ swarms: [newerCompleted, olderActive] });
    swarmApi.resume.mockResolvedValue({
      swarm: { ...olderActive, objective: "Continue older live" },
      resumedSeq: 9,
      standingMembers: ["worker-a"],
    });
    const { result } = setupComposer("/swarm Continue older live");

    await act(async () => {
      await result.current.props.onSend([]);
    });

    await waitFor(() =>
      expect(swarmApi.resume).toHaveBeenCalledWith(
        expect.objectContaining({ swarmId: "sw-older-live", objective: "Continue older live" }),
      ),
    );
    expect(swarmApi.start).not.toHaveBeenCalled();
  });
});
