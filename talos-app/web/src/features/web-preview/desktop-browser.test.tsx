// @vitest-environment jsdom
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { DesktopBrowserState } from "@talos/sdk-app-server/desktop";
import { useDesktopBrowserWorkspace } from "./desktop-browser";
import { getDesktopBrowserPreferences, setDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import { useAppStore } from "@/shared/store/app-store";
const fixture = vi.hoisted(() => ({
  request: vi.fn(),
  invoke: vi.fn(),
  getBrowserConfig: vi.fn(),
  receive: undefined as ((state: DesktopBrowserState) => void) | undefined,
}));
vi.mock("@/shared/api/desktop-client", () => {
  const browserWorkspace = {
    request: fixture.request,
    onState: (receive: typeof fixture.receive) => {
      fixture.receive = receive;
      return () => { fixture.receive = undefined; };
    },
  };
  return {
    getDesktopBridge: () => ({ browserWorkspace, invoke: fixture.invoke }),
    createDesktopTalosClient: () => ({ config: { get: fixture.getBrowserConfig } }),
  };
});
const state = (revision: number, revealTabId: string | null = null): DesktopBrowserState => ({ sessionId: "session", revision, revealTabId, error: null, tabs: [{ id: "1", url: "https://example.test/", title: "Native page", back: false, forward: false, loading: false }] });
beforeEach(() => {
  fixture.request.mockReset();fixture.request.mockResolvedValue({ status: "success", data: state(1) });
  fixture.getBrowserConfig.mockReset();
  fixture.getBrowserConfig.mockResolvedValue({
    type: "browser",
    config: { link_open_destination: "in_app", local_url_open_destination: "in_app", show_full_url: false },
  });
  setDesktopBrowserPreferences({ link_open_destination: "in_app", local_url_open_destination: "in_app", show_full_url: false });
  useAppStore.getState().setConnection({ userId: "alice", authStatus: "authenticated", authToken: "actor-token" });
  useAppStore.setState({ desktopBrowser: null, workspaceWindows: [], workspaceOpen: false, workspaceActiveKey: null });
});
afterEach(() => { cleanup(); });
it("uses the current presentation at action time without rebinding on resize or Settings", async () => {
  useAppStore.getState().setWorkspaceContext({ scope: "actor", context: { kind: "session", sessionId: "chat" } }, true);
  const agentStart = { sessionId: "chat", tabId: "1" };
  const { rerender } = renderHook(({ mode }: { mode?: "split" | "hint" }) => useDesktopBrowserWorkspace(mode), { initialProps: {} });
  await waitFor(() => expect(useAppStore.getState().desktopBrowser?.revision).toBe(1));
  act(() => fixture.receive?.({ ...state(2), agentStart }));
  expect(useAppStore.getState()).toMatchObject({ workspaceOpen: false, workspaceAgentTabId: null });
  rerender({ mode: "hint" });
  act(() => fixture.receive?.({ ...state(3), agentStart }));
  expect(useAppStore.getState()).toMatchObject({ workspaceOpen: false, workspaceAgentTabId: "1" });
  rerender({ mode: "split" });
  expect(useAppStore.getState().workspaceOpen).toBe(false);
  act(() => fixture.receive?.({ ...state(4), agentStart }));
  expect(useAppStore.getState().workspaceOpen).toBe(true);
  expect(fixture.request).toHaveBeenCalledTimes(1);
});

it("binds with actor credentials, silently receives Agent tabs and withdraws on scope change", async() => {
  const { unmount } = renderHook(useDesktopBrowserWorkspace);
  await waitFor(() => expect(useAppStore.getState().workspaceWindows).toHaveLength(1));
  expect(fixture.request).toHaveBeenCalledWith({ kind: "bind", actorCredentials: { credential: { type: "existing_session_token", token: "actor-token" } } });
  expect(useAppStore.getState().workspaceOpen).toBe(false);
  act(() => fixture.receive?.(state(2, "1")));expect(useAppStore.getState().workspaceOpen).toBe(true);
  act(() => fixture.receive?.(state(1)));expect(useAppStore.getState().desktopBrowser?.revision).toBe(2);
  unmount();expect(fixture.request).toHaveBeenLastCalledWith({ kind: "unbind", sessionId: "session" });
  expect(useAppStore.getState().workspaceWindows).toEqual([]);
});

it("loads Desktop browser preferences from the local Desktop client even when a remote Computer is selected", async () => {
  fixture.getBrowserConfig.mockResolvedValue({
    type: "browser",
    config: { link_open_destination: "system_browser", local_url_open_destination: "in_app", show_full_url: true },
  });
  useAppStore.setState({ selectedComputers: { "https://cloud.talos.love|alice": "remote-server-9" } });
  renderHook(useDesktopBrowserWorkspace);
  await waitFor(() =>
    expect(getDesktopBrowserPreferences()).toEqual({
      link_open_destination: "system_browser",
      local_url_open_destination: "in_app",
      show_full_url: true,
    }),
  );
  expect(fixture.getBrowserConfig).toHaveBeenCalledExactlyOnceWith("browser");

  act(() => {
    useAppStore.getState().setConnection({ userId: "", authStatus: "unauthenticated", authToken: "" });
  });
  await waitFor(() =>
    expect(getDesktopBrowserPreferences()).toEqual({
      link_open_destination: "in_app",
      local_url_open_destination: "in_app",
      show_full_url: false,
    }),
  );
});
