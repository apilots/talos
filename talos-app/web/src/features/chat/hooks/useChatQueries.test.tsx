// @vitest-environment jsdom

import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { QueryClient } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ModelSelection, SessionInfo } from "@talos/sdk-browser";

import { connectionScope } from "@/shared/store/connection-scope";
import { useAppStore } from "@/shared/store/app-store";
import { chatKeys, useDeleteProjectMutation, useDeleteSessionMutation, useProjectsQuery, useSessionActions, useUpdateSessionModelMutation } from "./useChatQueries";

const storeMocks = vi.hoisted(() => ({ resetStream: vi.fn(), closeSideChats: vi.fn() }));
const apiMocks = vi.hoisted(() => ({
  clearSession: vi.fn<typeof import("../api")["clearSession"]>(),
  compactSession: vi.fn<typeof import("../api")["compactSession"]>(),
  deleteSession: vi.fn<typeof import("../api")["deleteSession"]>(),
  deleteProject: vi.fn<typeof import("../api")["deleteProject"]>(),
  listProjects: vi.fn<typeof import("../api")["listProjects"]>(),
  updateSessionModel: vi.fn<typeof import("../api")["updateSessionModel"]>(),
}));

vi.mock("../api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../api")>()),
  compactSession: apiMocks.compactSession,
  clearSession: apiMocks.clearSession,
  deleteSession: apiMocks.deleteSession,
  deleteProject: apiMocks.deleteProject,
  listProjects: apiMocks.listProjects,
  updateSessionModel: apiMocks.updateSessionModel,
}));

vi.mock("@/shared/store/app-store", () => ({
  useAppStore: Object.assign((selector: (state: Record<string, unknown>) => unknown) =>
    selector({ connection: { authToken: "token", userId: "user-1" }, selectedComputers: {} }),
    { getState: () => ({ ...storeMocks, workspaceSnapshots: {} }) }),
}));

function createQueryHarness() {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = createQueryWrapper(queryClient);
  return { queryClient, wrapper };
}

describe("useProjectsQuery", () => {
  afterEach(() => {
    cleanup();
    apiMocks.listProjects.mockReset();
  });

  it("keeps pending removals in the sidebar without offering them for selection", async () => {
    const { wrapper, queryClient } = createQueryHarness();
    const pending = {
      id: "pending", name: "pending", directory: "", createdAt: 1, updatedAt: 1,
      status: { state: "missing", reason: null },
    } as const;
    const available = { ...pending, id: "available", name: "available", directory: "/repo", status: null };
    const missing = { ...pending, id: "missing", name: "missing", status: { state: "missing", reason: "path_not_found" } } as const;
    apiMocks.listProjects.mockResolvedValue([pending, available, missing]);
    const { result, rerender } = renderHook((enabled: boolean) => ({
      sidebar: useProjectsQuery("computer-a", true, "sidebar").data,
      selection: useProjectsQuery("computer-a", enabled).data,
    }), { wrapper, initialProps: true });
    await waitFor(() => expect(result.current.sidebar).toEqual([pending, available, missing]));
    expect(result.current.selection).toEqual([available, missing]);

    // Switching the library to All files hides its Project filter. The sidebar remains live.
    rerender(false);
    apiMocks.listProjects.mockResolvedValue([available]);
    await act(() => queryClient.invalidateQueries());
    await waitFor(() => expect(result.current.sidebar).toEqual([available]));
  });

  it("does not request the account-wide list before a Computer is known", async () => {
    const { wrapper } = createQueryHarness();
    apiMocks.listProjects.mockResolvedValue([]);
    const { result, rerender } = renderHook<ReturnType<typeof useProjectsQuery>, { nodeId?: string }>(
      ({ nodeId }) => useProjectsQuery(nodeId),
      { wrapper, initialProps: {} },
    );
    expect(result.current.fetchStatus).toBe("idle");
    expect(apiMocks.listProjects).not.toHaveBeenCalled();

    rerender({ nodeId: "computer-a" });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(apiMocks.listProjects).toHaveBeenCalledExactlyOnceWith("computer-a");
  });
});

describe("useUpdateSessionModelMutation", () => {
  afterEach(() => {
    cleanup();
    apiMocks.updateSessionModel.mockReset();
    vi.restoreAllMocks();
  });

  it("updates the cached model and reasoning effort before the request completes", async () => {
    let resolveUpdate: (() => void) | undefined;
    apiMocks.updateSessionModel.mockReturnValue(
      new Promise<void>((resolve) => {
        resolveUpdate = resolve;
      }),
    );
    const { queryClient, wrapper } = createQueryHarness();
    const connectionKey = useAppStore((state) => connectionScope(state.connection));
    const sessionKey = chatKeys.conversation(connectionKey, "session-1");
    queryClient.setQueryData(sessionKey, { owner: "server", session: {
      modelSelection: {
        modelRef: { provider: "deepseek", id: "deepseek-v4-flash" },
        reasoningEffort: "light",
      },
    } as SessionInfo });
    const { result } = renderHook(() => useUpdateSessionModelMutation("session-1"), { wrapper });
    const nextSelection: ModelSelection = {
      modelRef: { provider: "anthropic", id: "claude-opus" },
      reasoningEffort: "high",
    };

    act(() => result.current.mutate(nextSelection));

    await waitFor(() => {
      expect(queryClient.getQueryData<{ session: SessionInfo }>(sessionKey)?.session.modelSelection).toEqual(
        nextSelection,
      );
    });

    resolveUpdate?.();
  });

  it("persists consecutive selections in the order they were made", async () => {
    const resolvers: Array<() => void> = [];
    apiMocks.updateSessionModel.mockImplementation(
      () => new Promise<void>((resolve) => resolvers.push(resolve)),
    );
    const { queryClient, wrapper } = createQueryHarness();
    const sessionKey = chatKeys.conversation(useAppStore((state) => connectionScope(state.connection)), "session-1");
    queryClient.setQueryData(sessionKey, { owner: "server", session: {
      modelSelection: {
        modelRef: { provider: "deepseek", id: "deepseek-v4-flash" },
        reasoningEffort: "light",
      },
    } as SessionInfo });
    const { result } = renderHook(() => useUpdateSessionModelMutation("session-1"), { wrapper });
    const firstSelection: ModelSelection = {
      modelRef: { provider: "anthropic", id: "claude-opus" },
      reasoningEffort: "medium",
    };
    const finalSelection: ModelSelection = {
      modelRef: { provider: "anthropic", id: "claude-opus" },
      reasoningEffort: "high",
    };

    act(() => {
      result.current.mutate(firstSelection);
      result.current.mutate(finalSelection);
    });

    await waitFor(() => expect(apiMocks.updateSessionModel).toHaveBeenCalledTimes(1));
    expect(apiMocks.updateSessionModel).toHaveBeenNthCalledWith(
      1,
      "session-1",
      firstSelection,
    );
    expect(queryClient.getQueryData<{ session: SessionInfo }>(sessionKey)?.session.modelSelection).toEqual(
      finalSelection,
    );

    act(() => resolvers[0]?.());

    await waitFor(() => expect(apiMocks.updateSessionModel).toHaveBeenCalledTimes(2));
    expect(apiMocks.updateSessionModel).toHaveBeenNthCalledWith(
      2,
      "session-1",
      finalSelection,
    );
    expect(queryClient.getQueryData<{ session: SessionInfo }>(sessionKey)?.session.modelSelection).toEqual(
      finalSelection,
    );

    act(() => resolvers[1]?.());
    await waitFor(() => {
      expect(queryClient.getQueryData<{ session: SessionInfo }>(sessionKey)?.session.modelSelection).toEqual(
        finalSelection,
      );
    });
  });
});

describe("useSessionActions", () => {
  afterEach(() => {
    cleanup();
    apiMocks.compactSession.mockReset();
    vi.restoreAllMocks();
  });

  it("stores the compacted session as the current session cache", async () => {
    const previousSession = {
      id: "session-1",
      usage: {
        tokens: {
          input_tokens: 11_037,
          output_tokens: 35,
          total_tokens: 11_072,
          cache_creation_input_tokens: null,
          cache_read_input_tokens: 3_712,
        },
        context: {
          contextWindowTokens: 258_000,
          effectivePromptBudgetTokens: 250_000,
          measuredAt: 1,
          usedTokens: 219_000,
        },
      },
    } as SessionInfo;
    const compactedSession = {
      ...previousSession,
      usage: {
        tokens: {
          input_tokens: 11_341,
          output_tokens: 452,
          total_tokens: 11_793,
          cache_creation_input_tokens: null,
          cache_read_input_tokens: 3_968,
        },
        context: previousSession.usage.context,
      },
    } as SessionInfo;
    apiMocks.compactSession.mockResolvedValue(compactedSession);
    const { queryClient, wrapper } = createQueryHarness();
    const sessionKey = chatKeys.conversation(useAppStore((state) => connectionScope(state.connection)), "session-1");
    queryClient.setQueryData(sessionKey, { owner: "server", session: { ...previousSession, boundAgentId: "reviewer" } });
    const { result } = renderHook(() => useSessionActions("session-1"), { wrapper });

    await act(async () => result.current.compact.mutateAsync());

    expect(queryClient.getQueryData(sessionKey)).toEqual({ owner: "server", session: { ...compactedSession, boundAgentId: "reviewer" } });
  });
});

describe("metadata deletion completion", () => {
  afterEach(() => {
    cleanup();
    apiMocks.deleteSession.mockReset();
    apiMocks.deleteProject.mockReset();
    vi.restoreAllMocks();
  });

  it("removes a deleted session from caches without waiting for list reconciliation", async () => {
    apiMocks.deleteSession.mockResolvedValue(undefined);
    const { queryClient, wrapper } = createQueryHarness();
    const scope = useAppStore((state) => connectionScope(state.connection));
    const sessionKey = chatKeys.session(scope, "deleted");
    const listKey = chatKeys.sessions(JSON.stringify([scope, "computer"]));
    queryClient.setQueryData(listKey, { sessions: [{ id: "deleted" }, { id: "retained" }] });
    queryClient.setQueryData(sessionKey, { id: "deleted" });
    let finishRefresh!: () => void;
    vi.spyOn(queryClient, "invalidateQueries").mockReturnValue(new Promise<void>((resolve) => { finishRefresh = resolve; }));
    const { result } = renderHook(() => useDeleteSessionMutation(), { wrapper });
    await act(() => result.current.mutateAsync("deleted"));
    expect(queryClient.getQueryData(listKey)).toEqual({ sessions: [{ id: "retained" }] });
    expect(queryClient.getQueryData(sessionKey)).toBeUndefined();
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    finishRefresh();
  });

  it("retains the project cache until removal is confirmed", async () => {
    apiMocks.deleteProject.mockRejectedValueOnce(new Error("unverified")).mockResolvedValueOnce(undefined);
    const { queryClient, wrapper } = createQueryHarness();
    const scope = useAppStore((state) => connectionScope(state.connection));
    const listKey = chatKeys.projects(JSON.stringify([scope, undefined]));
    const previous = [{ id: "pending" }, { id: "retained" }];
    queryClient.setQueryData(listKey, previous);
    const { result } = renderHook(() => useDeleteProjectMutation(), { wrapper });
    await act(async () => { await expect(result.current.mutateAsync("pending")).rejects.toThrow("unverified"); });
    expect(queryClient.getQueryData(listKey)).toEqual(previous);
    await act(() => result.current.mutateAsync("pending"));
    expect(queryClient.getQueryData(listKey)).toEqual([{ id: "retained" }]);
  });

  it("removes a deleted project without waiting for a refresh of retained directory metadata", async () => {
    apiMocks.deleteProject.mockResolvedValue(undefined);
    const { queryClient, wrapper } = createQueryHarness();
    const scope = useAppStore((state) => connectionScope(state.connection));
    const listKey = chatKeys.projects(JSON.stringify([scope, undefined]));
    queryClient.setQueryData(listKey, [{ id: "deleted" }, { id: "retained" }]);
    let finishRefresh!: () => void;
    vi.spyOn(queryClient, "invalidateQueries").mockReturnValue(new Promise<void>((resolve) => { finishRefresh = resolve; }));
    const { result } = renderHook(() => useDeleteProjectMutation(), { wrapper });
    await act(() => result.current.mutateAsync("deleted"));
    expect(queryClient.getQueryData(listKey)).toEqual([{ id: "retained" }]);
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    finishRefresh();
  });

  it("preserves cached metadata when the backend rejects active or unverified deletion", async () => {
    apiMocks.deleteSession.mockRejectedValue(new Error("unverified"));
    const { queryClient, wrapper } = createQueryHarness();
    const listKey = chatKeys.sessions("connection");
    const previous = [{ id: "retained" }];
    queryClient.setQueryData(listKey, previous);
    const { result } = renderHook(() => useDeleteSessionMutation(), { wrapper });
    await act(async () => { await expect(result.current.mutateAsync("retained")).rejects.toThrow("unverified"); });
    expect(queryClient.getQueryData(listKey)).toEqual(previous);
  });
});

it("clears canonical history and restarts observation before exposing an empty Session", async () => {
  const { queryClient, wrapper } = createQueryHarness();
  const restart = vi.fn();
  const scope = useAppStore(state => connectionScope(state.connection));
  const historyKey = chatKeys.sessionHistory(scope, "session-1");
  queryClient.setQueryData(historyKey, { data: ["old"], nextCursor: "old", lastStableEventId: "ev_20" });
  apiMocks.clearSession.mockResolvedValue({ id: "session-1", nodeId: "local", messageCount: 0 } as SessionInfo);
  const { result } = renderHook(() => useSessionActions("session-1", restart), { wrapper });
  await act(() => result.current.clear.mutateAsync());
  expect(queryClient.getQueryData(historyKey)).toEqual({ data: [], nextCursor: null, lastStableEventId: null });
  expect(restart).toHaveBeenCalledOnce();
  expect(storeMocks.closeSideChats).toHaveBeenCalledWith(JSON.stringify([scope, "session", "session-1"]), "local");
  expect(storeMocks.resetStream).toHaveBeenCalledWith("session-1", { clearIdentities: true, historyGeneration: 1 });
});
