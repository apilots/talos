// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import "@/shared/i18n/setup";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { BrowserPreferencesConfig, BrowserSnapshot, Plugin } from "@talos/sdk-browser";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createQueryWrapper } from "@/shared/test/query-wrapper";
import { getDesktopBrowserPreferences, resetDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import { SettingsBrowserSection } from "./SettingsBrowserSection";

const mocks = vi.hoisted(() => ({
  nodeId: "local",
  browserData: null as BrowserSnapshot | null,
  operate: vi.fn(),
  mcpList: vi.fn().mockResolvedValue({ data: [], nextCursor: null }),
  listPlugins: vi.fn(),
  enablePlugin: vi.fn(),
  disablePlugin: vi.fn(),
  getBrowserConfig: vi.fn(),
  updateBrowserConfig: vi.fn(),
  clearDesktopBrowsingData: vi.fn(),
  listBrowserImportSources: vi.fn(),
  importBrowserData: vi.fn(),
  hasDesktopBridge: true,
}));

vi.mock("@/features/computers", () => ({
  useEnvironmentKey: () => "env-test",
  useSelectedComputerId: () => mocks.nodeId,
  useLocalComputer: () => ({ nodeId: "local" }),
  useBrowser: () => ({
    data: mocks.browserData,
    isLoading: false,
    error: null,
    refetch: vi.fn().mockResolvedValue({}),
  }),
}));

vi.mock("@/shared/api/client", () => ({
  getTalosClient: () => ({
    browser: { operate: mocks.operate },
    mcp: { list: mocks.mcpList },
  }),
}));

vi.mock("@/features/plugins/api", () => ({
  listManagedMcpPlugins: mocks.listPlugins,
  enablePlugin: mocks.enablePlugin,
  disablePlugin: mocks.disablePlugin,
}));

vi.mock("../../api", () => ({
  getBrowserConfig: mocks.getBrowserConfig,
  updateBrowserConfig: mocks.updateBrowserConfig,
}));

vi.mock("@/features/web-preview/desktop-browser", () => ({
  clearDesktopBrowsingData: mocks.clearDesktopBrowsingData,
}));

vi.mock("@/shared/api/desktop-client", () => ({
  getDesktopBridge: () =>
    mocks.hasDesktopBridge
      ? {
          browserWorkspace: {},
          browserImport: {
            listBrowserImportSources: mocks.listBrowserImportSources,
            importBrowserData: mocks.importBrowserData,
            queryImportedBrowserHistory: vi.fn(),
            lookupImportedBrowserPasswords: vi.fn(),
            fillImportedBrowserPassword: vi.fn(),
          },
        }
      : undefined,
}));

const browserPlugin = (enabled = true): Plugin => ({
  id: "plugin_db03ad38c5bfbfed8f9bdd34",
  kind: "mcp_server",
  metadata: { name: "browser", display_name: "Talos Browser", description: "", short_description: null, icon: null, license: null },
  documents: [],
  source_id: "official",
  path_in_source: "browser",
  source_commit: "abc",
  status: { status: "installed", install_id: "inst-browser", installed_path: "/tmp/b", installed_commit: "abc", enabled },
  definition: {
    kind: "mcp_server",
    plugin: {
      manifest_path: "m.json",
      server: { name: "browser", display_name: "Talos Browser", description: "", transport: { type: "stdio", command: "b", args: [], env: {}, cwd: null } },
    },
  },
  warnings: [],
});

const desktopSnapshot = (): BrowserSnapshot => ({
  host: "desktop",
  enabled: true,
  selectedTargetId: "managed",
  targets: [
    { targetId: "managed", displayName: "Talos browser", kind: "managed", readiness: { status: "ready" }, localOpen: "desktopOwned" },
    { targetId: "connected", displayName: "My Chrome", kind: "connected", readiness: { status: "needsConnection" }, localOpen: "externalUserWindow" },
  ],
  display: { kind: "unavailable", reason: "nativeHost" },
  control: { generation: "g1", epoch: 1, owner: { kind: "idle" }, revision: 3 },
});

describe("SettingsBrowserSection", () => {
  beforeEach(() => {
    mocks.nodeId = "local";
    mocks.hasDesktopBridge = true;
    resetDesktopBrowserPreferences();
    mocks.browserData = desktopSnapshot();
    mocks.listPlugins.mockResolvedValue({ plugins: [browserPlugin(true)], warnings: [] });
    mocks.operate.mockResolvedValue(desktopSnapshot());
    mocks.disablePlugin.mockResolvedValue({ plugin: browserPlugin(false) });
    mocks.getBrowserConfig.mockResolvedValue({
      type: "browser",
      config: { link_open_destination: "in_app", local_url_open_destination: "in_app", show_full_url: false },
    });
    mocks.updateBrowserConfig.mockImplementation((config: BrowserPreferencesConfig) =>
      Promise.resolve({ type: "browser", config }),
    );
    mocks.clearDesktopBrowsingData.mockResolvedValue(null);
    mocks.listBrowserImportSources.mockResolvedValue({
      status: "success",
      data: {
        sources: [
          {
            profileId: "profile-0123456789abcdef01234567",
            browserFamily: "chrome",
            browserName: "Google Chrome",
            profileName: "whoami",
            isRunning: false,
            available: { passwords: true, cookies: true, history: true, extensions: false },
          },
        ],
      },
    });
  });

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it("manages plugin toggle, automation pause, target selection, preferences, and clearing data on Desktop", async () => {
    render(<SettingsBrowserSection canManageConfig />, { wrapper: createQueryWrapper() });

    const enableSwitch = await screen.findByRole("switch", { name: "Enable built-in browser" });
    await waitFor(() => expect(enableSwitch).not.toBeDisabled());
    fireEvent.click(enableSwitch);
    await waitFor(() => expect(mocks.disablePlugin).toHaveBeenCalledOnce());

    fireEvent.click(screen.getByRole("button", { name: "Pause agent" }));
    await waitFor(() => expect(mocks.operate).toHaveBeenCalledWith({ operation: { kind: "pause", expectedRevision: 3 } }));

    fireEvent.click(screen.getByRole("switch", { name: "Show full URL in address bar" }));
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() =>
      expect(mocks.updateBrowserConfig).toHaveBeenCalledWith(
        { link_open_destination: "in_app", local_url_open_destination: "in_app", show_full_url: true },
        "local",
      ),
    );

    fireEvent.click(screen.getByRole("button", { name: "Clear browsing data" }));
    fireEvent.click(screen.getByRole("button", { name: "Clear" }));
    await waitFor(() => expect(mocks.clearDesktopBrowsingData).toHaveBeenCalledOnce());

    fireEvent.click(screen.getByRole("button", { name: "Import…" }));
    expect(await screen.findByText("Import from your browser")).toBeInTheDocument();
    expect(document.body.textContent).not.toContain("talos.yaml");
    expect(document.body.textContent).not.toContain("runtime.json");
  });

  it("shows unavailable state and hides Desktop preferences on plain Server", async () => {
    mocks.browserData = {
      host: "server",
      enabled: true,
      selectedTargetId: null,
      targets: [],
      display: { kind: "unavailable", reason: "notBundled" },
      control: { generation: "g1", epoch: 1, owner: { kind: "idle" }, revision: 1 },
    };

    render(<SettingsBrowserSection canManageConfig />, { wrapper: createQueryWrapper() });

    expect(await screen.findByText("Browser unavailable on this Computer")).toBeInTheDocument();
    expect(screen.queryByText("General preferences")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pause agent" })).not.toBeInTheDocument();
  });

  it("hides Clear browsing data and keeps local Desktop preferences untouched when viewing a remote Desktop", async () => {
    mocks.nodeId = "remote-desktop-2";
    mocks.getBrowserConfig.mockResolvedValue({
      type: "browser",
      config: { link_open_destination: "system_browser", local_url_open_destination: "system_browser", show_full_url: true },
    });

    render(<SettingsBrowserSection canManageConfig />, { wrapper: createQueryWrapper() });

    expect(await screen.findByText("General preferences")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Clear browsing data" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Import…" })).not.toBeInTheDocument();
    expect(getDesktopBrowserPreferences().show_full_url).toBe(false);
  });

  it("does not fetch browser config and disables controls when canManageConfig is false", async () => {
    render(<SettingsBrowserSection canManageConfig={false} />, { wrapper: createQueryWrapper() });

    const enableSwitch = await screen.findByRole("switch", { name: "Enable built-in browser" });
    expect(enableSwitch).toBeDisabled();
    expect(screen.getByRole("button", { name: "Pause agent" })).toBeDisabled();
    expect(screen.queryByText("General preferences")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Import…" })).not.toBeInTheDocument();
    expect(mocks.getBrowserConfig).not.toHaveBeenCalled();
  });
});
