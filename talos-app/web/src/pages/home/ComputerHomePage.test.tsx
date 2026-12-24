// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { StrictMode, type ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, useLocation } from "react-router-dom";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { i18n } from "@/shared/i18n/setup";
import { resetTalosClientFactory, setTalosClientFactory, type TalosWebClient } from "@/shared/api/client";
import { connectionScope } from "@/shared/store/connection-scope";
import { useAppStore } from "@/shared/store/app-store";
import { topologyNodes } from "@/shared/test/computer-topology.fixture";
import { ComputerHomePage } from "./ComputerHomePage";

const desktop = vi.hoisted(() => ({ active: false }));
vi.mock("@/shared/api/desktop-client", () => ({ isDesktopRuntime: () => desktop.active, getDesktopBridge: () => desktop.active ? {} : undefined }));
vi.mock("@talos/sdk-app-server/desktop", async (importOriginal) => ({
  ...await importOriginal<typeof import("@talos/sdk-app-server/desktop")>(),
  createElectronAppServerClient: () => ({ desktop: { computerIdentity:  () => Promise.resolve(({ nodeId: "desktop-local", controlPlaneEndpoint: null, systemInfo: null })) } }),
}));
const list = vi.fn();
const localComputer = vi.fn();
const query = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } });

function Location() { return <output aria-label="Location">{useLocation().pathname}</output>; }
function show(path = "/files", content: ReactNode = <ComputerHomePage />) {
  return render(<StrictMode><QueryClientProvider client={query}><MemoryRouter initialEntries={[path]}>{content}<Location /></MemoryRouter></QueryClientProvider></StrictMode>);
}

beforeEach(() => {
  desktop.active = false;
  localComputer.mockReset().mockResolvedValue({ nodeId: null });
  void i18n.changeLanguage("en");
  list.mockReset().mockResolvedValue({ data: topologyNodes, total: 2, nextCursor: null });
  useAppStore.setState({
    selectedComputers: {}, workspaceWindows: [], workspaceSnapshots: {}, workspaceOwner: null, workspaceOpen: false,
    connection: { ...useAppStore.getInitialState().connection, authStatus: "authenticated", accountType: "Max", userId: "alice" },
  });
  setTalosClientFactory(() => ({
    computers: {
      local: localComputer, list,
      read: async ({ nodeId }: { nodeId: string }) =>
        topologyNodes.find(node => node.nodeId === nodeId) ?? Promise.reject(new TypeError("Directory unavailable")),
    },
    browser: { operate:  () => Promise.resolve(({ enabled: false, host: "docker", selectedTargetId: null, targets: [], display: { kind: "dockerDesktop", targetId: "managed" }, control: { generation: "gen-1", revision: 1, epoch: 0, owner: { kind: "idle" } } })) },
  }) as unknown as TalosWebClient);
});
afterEach(() => { cleanup(); query.clear(); resetTalosClientFactory(); });

it("uses the existing computer rows and selects even an offline computer without changing its status", async () => {
  show();
  expect(await screen.findByRole("heading", { name: "Choose a computer" })).toBeVisible();
  expect(await screen.findByRole("button", { name: "Studio · Online" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Build Computer · Offline" }));
  expect(useAppStore.getState().selectedComputers[connectionScope(useAppStore.getState().connection)]).toBe("computer-b");
  expect(screen.getByLabelText("Location")).toHaveTextContent("/");
});

it.each(["starting", "restarting", "stopped", "error", "ready"] as const)("shows current Desktop runtime %s in the home picker despite stale directory availability", async (kind) => {
  desktop.active = true;
  list.mockResolvedValue({ data: [{ ...topologyNodes[0], nodeId: "desktop-local", available: kind !== "ready", status: "disabled" }], total: 1, nextCursor: null });
  useAppStore.getState().setConnection({ desktopRuntimeState: { kind, message: null } });
  show();
  const label = `Studio · ${i18n.t("computers:local")} · ${i18n.t(`computers:localRuntime.${kind}`)} · ${i18n.t("computers:remoteDisabled")}`;
  expect(await screen.findByRole("button", { name: label })).toBeVisible();
  act(() => useAppStore.getState().setConnection({ desktopRuntimeState: { kind: "restarting", message: null } }));
  expect(screen.getByRole("button", { name: `Studio · ${i18n.t("computers:local")} · ${i18n.t("computers:localRuntime.restarting")} · ${i18n.t("computers:remoteDisabled")}` })).toBeVisible();
});

it("keeps Web host Computers under Server status authority", async () => {
  localComputer.mockResolvedValue({ nodeId: topologyNodes[0].nodeId });
  useAppStore.getState().setConnection({ desktopRuntimeState: { kind: "restarting", message: null } });
  show();
  await waitFor(() => expect(useAppStore.getState().selectedComputers[connectionScope(useAppStore.getState().connection)]).toBe(topologyNodes[0].nodeId));
  expect(await screen.findByRole("button", { name: "Studio · Online" })).toBeVisible();
  expect(screen.queryByRole("button", { name: /This computer/ })).not.toBeInTheDocument();
});

it("shows connection help inline when no personal computers are registered", async () => {
  list.mockResolvedValue({ data: [], total: 0, nextCursor: null });
  show();
  expect(await screen.findByRole("heading", { name: "Connect a personal computer" })).toBeVisible();
  expect(screen.getByText(/then sign in with the same account/)).toBeVisible();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(screen.queryByRole("tablist")).not.toBeInTheDocument();
  expect(document.body).toHaveFocus();
});

it("does not confuse directory loading or failure with zero registered computers and supports retry", async () => {
  let reject!: (reason: Error) => void;
  list.mockImplementationOnce(() => new Promise((_resolve, fail) => { reject = fail; }));
  show();
  expect(within(screen.getByRole("region", { name: "Home" })).getByRole("status")).toHaveTextContent("Loading");
  expect(screen.queryByRole("heading", { name: "Connect a personal computer" })).not.toBeInTheDocument();
  await waitFor(() => expect(list).toHaveBeenCalled());
  await act(() => Promise.resolve(reject(new TalosApiError({ code: AppProtocol.ErrorCode.ServiceUnavailable, message: "Directory unavailable.", localization: null }))));
  expect(await screen.findByRole("alert")).toHaveTextContent(i18n.t("computers:networkError"));
  expect(screen.getByRole("alert")).toHaveClass("text-danger");
  expect(screen.queryByRole("heading", { name: "Connect a personal computer" })).not.toBeInTheDocument();
  list.mockResolvedValue({ data: [], total: 0, nextCursor: null });
  fireEvent.click(screen.getByRole("button", { name: "Retry now" }));
  expect(await screen.findByRole("heading", { name: "Connect a personal computer" })).toBeVisible();
});

it.each([false, true])("hides cached remotes after directory failure while preserving the local Desktop (Desktop=%s)", async (native) => {
  desktop.active = native;
  useAppStore.getState().setConnection({ desktopRuntimeState: { kind: "ready", message: null } });
  show();
  await screen.findByRole("button", { name: "Studio · Online" });
  const scope = connectionScope(useAppStore.getState().connection);
  list.mockRejectedValue(new TypeError("Offline"));
  await act(async () => { await query.refetchQueries({ queryKey: ["talos", scope, "computers"] }); });
  expect(await screen.findByRole("alert")).toHaveTextContent(i18n.t("computers:networkError"));
  expect(screen.queryByRole("button", { name: /Studio|Build Computer/ })).not.toBeInTheDocument();
  expect(useAppStore.getState().selectedComputers[scope]).not.toBe(topologyNodes[0].nodeId);
  if (native) {
    const local = screen.getByRole("button", { name: "This computer · This computer · Ready" });
    expect(local).toBeEnabled();
    fireEvent.click(local);
    expect(useAppStore.getState().selectedComputers[scope]).toBe("desktop-local");
  }
  list.mockResolvedValue({ data: topologyNodes, total: 2, nextCursor: null });
  fireEvent.click(screen.getByRole("button", { name: i18n.t("common:retryNow") }));
  await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
  expect(screen.getByRole("button", { name: "Studio · Online" })).toBeEnabled();
});

it.each([false, true])("keeps this Desktop selectable when an empty cloud directory fails (cached=%s)", async (cached) => {
  desktop.active = true;
  useAppStore.getState().setConnection({ desktopRuntimeState: { kind: "starting", message: null } });
  list.mockImplementation(() => cached ? Promise.resolve({ data: [], total: 0, nextCursor: null }) : Promise.reject(new TypeError("Offline")));
  show();
  if (cached) {
    await screen.findByRole("button", { name: /This computer.*Starting/ });
    list.mockRejectedValue(new TypeError("Offline"));
    await act(async () => { await query.refetchQueries({ queryKey: ["talos", connectionScope(useAppStore.getState().connection), "computers"] }); });
  }
  expect(await screen.findByRole("alert")).toHaveTextContent(i18n.t("computers:networkError"));
  const local = await screen.findByRole("button", { name: /This computer · This computer · Starting…/ });
  expect(screen.queryByRole("button", { name: "Studio · Online" })).not.toBeInTheDocument();
  fireEvent.click(local);
  expect(useAppStore.getState().selectedComputers[connectionScope(useAppStore.getState().connection)]).toBe("desktop-local");
});

it("searches beyond the initial computer list without treating no matches as an unregistered account", async () => {
  const more = { ...topologyNodes[0], nodeId: "remote", displayName: "Remote office" };
  list.mockImplementation(({ query: search }) => Promise.resolve(search
    ? { data: search === "office" ? [more] : [], total: search === "office" ? 1 : 0, nextCursor: null }
    : { data: topologyNodes, total: 21, nextCursor: "next" }));
  show();
  const search = await screen.findByRole("searchbox", { name: "Search personal computers" });
  expect(screen.queryByRole("button", { name: "Show more" })).not.toBeInTheDocument();
  fireEvent.change(search, { target: { value: "office" } });
  await waitFor(() => expect(list).toHaveBeenCalledWith(expect.objectContaining({ query: "office" }), expect.any(AbortSignal)));
  expect(await screen.findByRole("button", { name: "Remote office · Online" })).toBeVisible();
  expect(screen.queryByRole("button", { name: "Studio · Online" })).not.toBeInTheDocument();
  fireEvent.change(search, { target: { value: "no-match" } });
  expect(await screen.findByText("No personal computers found")).toBeVisible();
  expect(screen.getByRole("heading", { name: "Choose a computer" })).toBeVisible();
  expect(screen.queryByRole("heading", { name: "Connect a personal computer" })).not.toBeInTheDocument();
});

it("translates the first-computer prompt and connection guidance", async () => {
  await i18n.changeLanguage("zh-CN");
  list.mockResolvedValue({ data: [], total: 0, nextCursor: null });
  show();
  expect(await screen.findByRole("heading", { name: "添加个人电脑" })).toBeVisible();
  expect(screen.getByText(/然后登录同一账号/)).toBeVisible();
});
