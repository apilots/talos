// @vitest-environment jsdom

import { QueryClient } from "@tanstack/react-query";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router-dom";

import "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { chatKeys } from "../hooks/chat-query-keys";
import { SidebarContainer } from "./SidebarContainer";
import type { Sidebar } from "@/widgets/sidebar/Sidebar";

const mocks = vi.hoisted(() => ({
  sidebarProps: undefined as ComponentProps<typeof Sidebar> | undefined,
  deleteSession: vi.fn<typeof import("../api").deleteSession>(),
  toggleSessionPin: vi.fn(),
  listSessions: vi.fn(),
  listProjects: vi.fn(),
  resetStream: vi.fn(),
  setSessionStatus: vi.fn(),
}));

vi.mock("@/widgets/sidebar/Sidebar", () => ({
  Sidebar: (props: ComponentProps<typeof Sidebar>) => {
    mocks.sidebarProps = props;
    return <div data-testid="sidebar">{props.workspaceError}</div>;
  },
}));

vi.mock("../hooks/useToggleSessionPinMutation", () => ({
  useToggleSessionPinMutation: () => ({ mutateAsync: mocks.toggleSessionPin }),
}));
vi.mock("../api", async (importOriginal) => ({
  ...await importOriginal<typeof import("../api")>(),
  listProjects: mocks.listProjects,
  listSessions: mocks.listSessions,
  deleteSession: (sessionId: string) => mocks.deleteSession(sessionId),
}));
vi.mock("@/features/auth", () => ({ useLogout: () => vi.fn(), logoutUser: vi.fn() }));

function showSidebar(path = "/", pinnedIds: string[] = []) {
  const state = useAppStore.getState();
  state.setConnection({ authStatus: "authenticated", accountType: "Pro", authUsername: "user", userId: "user" });
  const scope = connectionScope(useAppStore.getState().connection);
  state.selectComputer(scope, "local");
  for (const id of ["session-known-project", "session-chat"]) state.setStreamMeta(id, { isStreaming: true });
  useAppStore.setState({
    resetStream: mocks.resetStream,
    setSessionStatus: mocks.setSessionStatus,
  });

  const client = new QueryClient({ defaultOptions: { queries: { enabled: false } } });
  const key = JSON.stringify([scope, "local"]);
  client.setQueryData(chatKeys.projects(key), [{
    id: "project-known", name: "Known", directory: "/tmp/known", createdAt: 1, updatedAt: 1, origin: "server", sessionCount: 1,
  }]);
  const session = (id: string, title: string, projectId: string | null, lastActivity: number) => ({
    id, title, projectId, lastActivity, createdAt: 1, pinned: pinnedIds.includes(id),
    modelSelection: { modelRef: { provider: "mock", id: "model-1" }, reasoningEffort: null },
  });
  const setSessions = (hasActiveTurn: boolean) => {
    const sessions = [
      { ...session("session-known-project", "Known project session", "project-known", 3), hasActiveTurn },
      session("session-missing-project", "Missing project session", "project-missing", 2),
      session("session-chat", "Chat session", null, 1),
    ];
    for (const group of [{ pinned: true, projectId: null }, { pinned: false, projectId: null }, { pinned: false, projectId: "project-known" }]) {
      client.setQueryData([...chatKeys.sessions(scope), "local", group], {
        sessions: sessions.filter(row => row.pinned === group.pinned && (group.pinned || Boolean(group.projectId) === (row.projectId === "project-known"))),
      });
    }
  };
  setSessions(true);
  const sidebar = () => <MemoryRouter initialEntries={[path]}><SidebarContainer /></MemoryRouter>;
  const { rerender } = render(sidebar(), { wrapper: createQueryWrapper(client) });
  act(() => mocks.sidebarProps?.projectGroups[0]?.onOpenChange?.(true));
  return (hasActiveTurn: boolean) => {
    setSessions(hasActiveTurn);
    rerender(sidebar());
  };
}

describe("SidebarContainer", () => {
  afterEach(() => {
    cleanup();
    useAppStore.setState(useAppStore.getInitialState());
    mocks.sidebarProps = undefined;
    vi.clearAllMocks();
    vi.useRealTimers();
  });

  it("pauses both lists offline and recovers from a delayed Computer registration", async () => {
    vi.useFakeTimers();
    const state = useAppStore.getState();
    state.selectComputer(connectionScope(state.connection), "computer");
    mocks.listSessions.mockResolvedValue({ sessions: [] });
    mocks.listProjects.mockRejectedValueOnce(new TypeError("Unavailable")).mockResolvedValue([]);
    const sidebar = (available: boolean) => (
      <MemoryRouter>
        <SidebarContainer computer={{ nodeId: "computer", available } as import("@talos/sdk-core").AppProtocol.NodeInfo} />
      </MemoryRouter>
    );
    const { rerender } = render(sidebar(false), { wrapper: createQueryWrapper() });
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(screen.getByRole("alert").textContent).toContain("offline");
    expect(mocks.listProjects).not.toHaveBeenCalled();
    expect(mocks.listSessions).not.toHaveBeenCalled();

    rerender(sidebar(true));
    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    expect(mocks.listProjects).toHaveBeenCalledExactlyOnceWith("computer");
    expect(mocks.listSessions).toHaveBeenCalledTimes(2);
    expect(mocks.listSessions).toHaveBeenCalledWith("computer", expect.objectContaining({ pinned: true }), expect.any(AbortSignal));
    expect(mocks.listSessions).toHaveBeenCalledWith("computer", expect.objectContaining({ withoutProject: true, limit: 20 }), expect.any(AbortSignal));
    expect(screen.getByRole("button", { name: "Retry now" })).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(5_100); });
    expect(screen.queryByRole("alert")).toBeNull();
    expect(mocks.listProjects).toHaveBeenCalledTimes(2);
    await act(async () => { await vi.advanceTimersByTimeAsync(5_100); });
    expect(mocks.listProjects).toHaveBeenCalledTimes(2);
  });

  it("polls the head and preserves the loaded depth when activity moves a chat", async () => {
    vi.useFakeTimers();
    const state = useAppStore.getState();
    state.selectComputer(connectionScope(state.connection), "computer");
    mocks.listProjects.mockResolvedValue([]);
    let order = ["a", "b", "c", "d", "e"];
    const cursors: string[] = [];
    mocks.listSessions.mockImplementation((_: string, { pinned, after }: { pinned: boolean; after?: string }) => {
      if (after) cursors.push(after);
      if (pinned) return Promise.resolve({ sessions: [] });
      const start = after ? order.indexOf(after) + 1 : 0;
      const sessions = order.slice(start, start + 2).map((id, index) => ({
        id, title: id, projectId: null, pinned: false, lastActivity: 10 - start - index,
        modelSelection: { modelRef: { id: "model-1" } },
      }));
      return Promise.resolve({ sessions, nextCursor: start + 2 < order.length ? order[start + 1] : undefined });
    });
    render(<MemoryRouter><SidebarContainer /></MemoryRouter>, { wrapper: createQueryWrapper() });
    const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    const ids = () => mocks.sidebarProps?.chats.map(row => row.id);
    await tick(100);
    expect(ids()).toEqual(["a", "b"]);
    mocks.sidebarProps?.loadNextChats?.();
    await tick(100);
    await tick(5_100);
    expect(ids()).toEqual(["a", "b", "c", "d"]);
    expect(cursors).toEqual(["b"]);
    // Changes from a second client below the first page must reach the open list.
    order = ["a", "b", "d", "e", "f"];
    await tick(30_000);
    expect(ids()).toEqual(["a", "b", "d", "e"]);
    expect(cursors).toEqual(["b", "b"]);
    order = ["e", "a", "b", "c", "d"];
    await tick(5_100);
    expect(ids()).toEqual(["e", "a", "b", "c"]);
  });

  it("refreshes from the head when another client updates a project during paging", async () => {
    const state = useAppStore.getState();
    state.selectComputer(connectionScope(state.connection), "computer");
    mocks.listProjects.mockResolvedValue([{
      id: "atlas", name: "Atlas", directory: "/atlas", createdAt: 1, updatedAt: 1, origin: "server", sessionCount: 6,
    }]);
    const client = new QueryClient();
    const page = { sessions: [], nextCursor: "atlas:5" };
    const aborted = vi.fn();
    mocks.listSessions.mockImplementation((_: string, query: { projectId?: string; after?: string }, signal: AbortSignal) => {
      if (!query.projectId) return Promise.resolve({ sessions: [] });
      if (!query.after) return Promise.resolve(page);
      return new Promise(resolve => signal.addEventListener("abort", () => {
        aborted();
        resolve({ sessions: [] });
      }));
    });
    render(<MemoryRouter><SidebarContainer /></MemoryRouter>, { wrapper: createQueryWrapper(client) });
    await waitFor(() => expect(mocks.sidebarProps?.projectGroups).toHaveLength(1));
    act(() => mocks.sidebarProps?.projectGroups[0].onOpenChange?.(true));
    await waitFor(() => expect(mocks.sidebarProps?.projectGroups[0].loadNext).toBeDefined());
    mocks.sidebarProps?.projectGroups[0].loadNext?.();
    expect(mocks.listSessions).toHaveBeenCalledWith("computer",
      expect.objectContaining({ projectId: "atlas", limit: 10, after: "atlas:5" }), expect.any(AbortSignal));
    await act(async () => { await client.invalidateQueries({ predicate: q => q.queryKey.includes("sessions") }); });
    expect(aborted).toHaveBeenCalledOnce();
    expect(mocks.listSessions).toHaveBeenLastCalledWith("computer",
      expect.objectContaining({ projectId: "atlas", limit: 5, after: undefined }), expect.any(AbortSignal));
  });

  it("keeps sessions visible when their project is missing from the project list", () => {
    showSidebar("/");

    expect(mocks.sidebarProps?.projectGroups).toHaveLength(1);
    expect(mocks.sidebarProps?.projectGroups[0]?.sessions.map((session) => session.id)).toEqual([
      "session-known-project",
    ]);
    expect(mocks.sidebarProps?.chats.map((session) => session.id)).toEqual([
      "session-missing-project",
      "session-chat",
    ]);
  });

  it("clears completed background activity despite stale running state", () => {
    const rerender = showSidebar("/sessions/session-chat");
    expect(mocks.sidebarProps?.projectGroups[0]?.sessions[0]?.status).toBe("running");

    rerender(false);
    expect(mocks.sidebarProps?.projectGroups[0]?.sessions[0]?.status).toBe("done");
    expect(mocks.sidebarProps?.chats.find((session) => session.id === "session-chat")?.status)
      .toBe("running");
  });

  it("displays saved aliases and clears only the deleted session in the current connection", async () => {
    const { connection, setConnection } = useAppStore.getState();
    const current = connectionScope({ ...connection, userId: "user" });
    const other = connectionScope({ ...connection, userId: "other" });
    const sessionAliasesByScope = {
      [current]: { "session-chat": "Saved title", unrelated: "Keep me" },
      [other]: { "session-chat": "Other title" },
    };
    localStorage.setItem("talos-web-ui", JSON.stringify({ version: 0, state: { sessionAliasesByScope } }));
    await useAppStore.persist.rehydrate();
    setConnection({ userId: "other" });
    expect(useAppStore.getState().sessionAliases).toEqual(sessionAliasesByScope[other]);

    showSidebar("/sessions/session-chat");
    expect(mocks.sidebarProps?.chats.map(({ label }) => label)).toEqual(["Missing project session", "Saved title"]);

    await act(async () => { await mocks.sidebarProps?.onDeleteSession("session-chat"); });
    expect(mocks.deleteSession).toHaveBeenCalledWith("session-chat");
    expect(mocks.resetStream).toHaveBeenCalledWith("session-chat");
    expect(mocks.setSessionStatus).toHaveBeenCalledWith("session-chat", undefined);
    expect(useAppStore.getState().sessionAliases).toEqual({ unrelated: "Keep me" });
    const saved = JSON.parse(localStorage.getItem("talos-web-ui") ?? "{}") as { state: { sessionAliasesByScope: unknown } };
    expect(saved.state.sessionAliasesByScope).toMatchObject({
      [current]: { unrelated: "Keep me" },
      [other]: sessionAliasesByScope[other],
    });
    expect(saved.state.sessionAliasesByScope).not.toHaveProperty([current, "session-chat"]);
  });

  it("moves pinned sessions out of projects and chats into pinnedSessions and toggles pin", async () => {
    showSidebar("/", ["session-known-project", "session-chat"]);

    expect(mocks.sidebarProps?.pinnedSessions?.map((session) => session.id)).toEqual([
      "session-known-project",
      "session-chat",
    ]);
    expect(mocks.sidebarProps?.projectGroups[0]?.sessions).toEqual([]);
    expect(mocks.sidebarProps?.chats.map((session) => session.id)).toEqual([
      "session-missing-project",
    ]);

    await mocks.sidebarProps?.onTogglePinSession?.("session-chat", false);
    expect(mocks.toggleSessionPin).toHaveBeenCalledWith({
      sessionId: "session-chat",
      pinned: false,
    });
    expect(mocks.sidebarProps?.pendingPinSessionIds?.size).toBe(0);
  });
});
