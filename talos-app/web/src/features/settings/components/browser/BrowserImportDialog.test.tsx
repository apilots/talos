// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { AppProtocol } from "@talos/sdk-core";
import type {
  BrowserImportResult,
  BrowserImportSource,
  DesktopBrowserImportBridge,
} from "@talos/sdk-app-server/desktop";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { i18n } from "@/shared/i18n/setup";
import { useAppStore } from "@/shared/store/app-store";
import { BrowserImportButton, BrowserImportDialog } from "./index";
import { queryImportedBrowserHistory } from "./browserImportApi";

const mocks = vi.hoisted(() => ({
  bridge: undefined as { browserImport?: DesktopBrowserImportBridge } | undefined,
}));

vi.mock("@/shared/api/desktop-client", () => ({
  getDesktopBridge: () => mocks.bridge,
}));

const SOURCES: BrowserImportSource[] = [
  {
    profileId: "profile-0123456789abcdef01234567",
    browserFamily: "chrome",
    browserName: "Google Chrome",
    profileName: "whoami",
    isRunning: false,
    available: { passwords: true, cookies: true, history: true, extensions: true },
  },
  {
    profileId: "profile-fedcba9876543210fedcba98",
    browserFamily: "edge",
    browserName: "Microsoft Edge",
    profileName: "Default",
    isRunning: true,
    available: { passwords: true, cookies: true, history: true, extensions: false },
  },
];

function renderWithI18n(ui: React.ReactElement) {
  return render(<I18nextProvider i18n={i18n}>{ui}</I18nextProvider>);
}

describe("BrowserImportButton & BrowserImportDialog", () => {
  const listBrowserImportSources = vi.fn();
  const importBrowserData = vi.fn();
  const queryImportedBrowserHistoryMock = vi.fn();

  beforeEach(async () => {
    vi.clearAllMocks();
    await i18n.changeLanguage("en");
    useAppStore.setState((state) => ({
      connection: { ...state.connection, authStatus: "authenticated", authToken: "tok-123" },
    }));
    mocks.bridge = {
      browserImport: {
        listBrowserImportSources,
        importBrowserData,
        queryImportedBrowserHistory: queryImportedBrowserHistoryMock,
        lookupImportedBrowserPasswords: vi.fn(),
        fillImportedBrowserPassword: vi.fn(),
      },
    };
    listBrowserImportSources.mockResolvedValue({
      status: "success",
      data: { sources: SOURCES },
    });
  });

  afterEach(async () => {
    cleanup();
    await i18n.changeLanguage("en");
  });

  it("hides the trigger button outside Desktop runtime and opens dialog in Desktop runtime", async () => {
    mocks.bridge = undefined;
    const { rerender } = renderWithI18n(<BrowserImportButton />);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();

    mocks.bridge = {
      browserImport: {
        listBrowserImportSources,
        importBrowserData,
        queryImportedBrowserHistory: queryImportedBrowserHistoryMock,
        lookupImportedBrowserPasswords: vi.fn(),
        fillImportedBrowserPassword: vi.fn(),
      },
    };
    rerender(
      <I18nextProvider i18n={i18n}>
        <BrowserImportButton />
      </I18nextProvider>,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Import…" }));
    expect(await screen.findByText("Import from your browser")).toBeInTheDocument();
  });

  it("renders exact defaults, updates close hint on source switch, and shows per-item counts", async () => {
    const outcome: BrowserImportResult = {
      profileId: SOURCES[0].profileId,
      browserName: "Google Chrome",
      profileName: "whoami",
      items: {
        passwords: { category: "passwords", status: "imported", importedCount: 4, skippedCount: 0 },
        cookies: {
          category: "cookies",
          status: "imported",
          importedCount: 12,
          skippedCount: 1,
          warningCode: "app_bound_encryption",
        },
        history: { category: "history", status: "imported", importedCount: 42, skippedCount: 0 },
        extensions: { category: "extensions", status: "skipped", importedCount: 0, skippedCount: 0 },
      },
    };
    importBrowserData.mockResolvedValue({ status: "success", data: outcome });

    const onImported = vi.fn();
    const user = userEvent.setup();
    renderWithI18n(<BrowserImportDialog onImported={onImported} onOpenChange={() => {}} open />);

    expect(await screen.findByText("Close Google Chrome completely before importing")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Saved passwords" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: "Cookies" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: "Browsing history" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: "Extensions" })).toHaveAttribute("aria-checked", "false");

    await user.selectOptions(screen.getByLabelText("Source browser profile"), SOURCES[1].profileId);
    expect(
      screen.getByText("Microsoft Edge is currently running. Close it completely, then refresh or retry."),
    ).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("Source browser profile"), SOURCES[0].profileId);
    await user.click(screen.getByRole("button", { name: "Import" }));

    await waitFor(() => {
      expect(importBrowserData).toHaveBeenCalledWith({
        profileId: SOURCES[0].profileId,
        selection: { passwords: true, cookies: true, history: true, extensions: false },
        actorCredentials: { credential: { type: "existing_session_token", token: "tok-123" } },
      });
    });

    expect(await screen.findByText("4 imported")).toBeInTheDocument();
    expect(screen.getByText("12 imported · 1 skipped")).toBeInTheDocument();
    expect(screen.getByText("42 imported")).toBeInTheDocument();
    expect(onImported).toHaveBeenCalledWith(outcome);
  });

  it("disables Import when nothing is selected and surfaces backend errors", async () => {
    importBrowserData.mockResolvedValue({
      status: "error",
      error: {
        code: AppProtocol.ErrorCode.Conflict,
        message: "Close Google Chrome completely before importing.",
        localization: null,
      },
    });
    const user = userEvent.setup();
    renderWithI18n(<BrowserImportDialog onOpenChange={() => {}} open />);

    await screen.findByText("Close Google Chrome completely before importing");
    await user.click(screen.getByRole("switch", { name: "Saved passwords" }));
    await user.click(screen.getByRole("switch", { name: "Cookies" }));
    await user.click(screen.getByRole("switch", { name: "Browsing history" }));
    expect(screen.getByRole("button", { name: "Import" })).toBeDisabled();

    await user.click(screen.getByRole("switch", { name: "Cookies" }));
    await user.click(screen.getByRole("button", { name: "Import" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Close Google Chrome completely before importing.",
    );
  });

  it("renders Chinese copy accurately in zh-CN locale", async () => {
    await i18n.changeLanguage("zh-CN");
    renderWithI18n(<BrowserImportDialog onOpenChange={() => {}} open />);

    expect(await screen.findByText("从外部浏览器导入")).toBeInTheDocument();
    expect(screen.getByText("选择要带入内置浏览器的数据")).toBeInTheDocument();
    expect(screen.getByText("导入前请先完全关闭 Google Chrome")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "已保存的密码" })).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("switch", { name: "扩展程序" })).toHaveAttribute("aria-checked", "false");
  });

  it("shows error with Retry instead of empty state when loading sources fails", async () => {
    listBrowserImportSources
      .mockResolvedValueOnce({
        status: "error",
        error: {
          code: AppProtocol.ErrorCode.InternalError,
          message: "Inspection failed",
          localization: null,
        },
      })
      .mockResolvedValueOnce({ status: "success", data: { sources: SOURCES } });

    const user = userEvent.setup();
    renderWithI18n(<BrowserImportDialog onOpenChange={() => {}} open />);

    expect(await screen.findByRole("alert")).toHaveTextContent("Inspection failed");
    expect(screen.queryByText("No supported browser profiles were found on this Computer.")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Close Google Chrome completely before importing")).toBeInTheDocument();
  });

  it("ignores stale source responses after reopen and skips onImported after unmount", async () => {
    let resolveFirst!: (val: unknown) => void;
    let resolveImport!: (val: unknown) => void;
    listBrowserImportSources
      .mockImplementationOnce(() => new Promise((resolve) => { resolveFirst = resolve; }))
      .mockResolvedValueOnce({ status: "success", data: { sources: [SOURCES[1]] } });
    importBrowserData.mockImplementationOnce(() => new Promise((resolve) => { resolveImport = resolve; }));

    const onImported = vi.fn();
    const { rerender, unmount } = renderWithI18n(
      <BrowserImportDialog onImported={onImported} onOpenChange={() => {}} open />,
    );

    rerender(
      <I18nextProvider i18n={i18n}>
        <BrowserImportDialog onImported={onImported} onOpenChange={() => {}} open={false} />
      </I18nextProvider>,
    );
    rerender(
      <I18nextProvider i18n={i18n}>
        <BrowserImportDialog onImported={onImported} onOpenChange={() => {}} open />
      </I18nextProvider>,
    );

    expect(
      await screen.findByText("Microsoft Edge is currently running. Close it completely, then refresh or retry."),
    ).toBeInTheDocument();

    resolveFirst({ status: "success", data: { sources: [SOURCES[0]] } });
    await Promise.resolve();
    expect(screen.queryByText("Close Google Chrome completely before importing")).not.toBeInTheDocument();

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Import" }));
    unmount();

    resolveImport({
      status: "success",
      data: {
        profileId: SOURCES[1].profileId,
        browserName: "Microsoft Edge",
        profileName: "Default",
        items: {
          passwords: { category: "passwords", status: "imported", importedCount: 1, skippedCount: 0 },
          cookies: { category: "cookies", status: "imported", importedCount: 1, skippedCount: 0 },
          history: { category: "history", status: "imported", importedCount: 1, skippedCount: 0 },
          extensions: { category: "extensions", status: "skipped", importedCount: 0, skippedCount: 0 },
        },
      },
    });
    await Promise.resolve();
    expect(onImported).not.toHaveBeenCalled();

    queryImportedBrowserHistoryMock.mockResolvedValueOnce({
      status: "success",
      data: { entries: [{ url: "https://talos.example", title: "Talos", visitCount: 2, lastVisitTime: 1000 }] },
    });
    const hist = await queryImportedBrowserHistory("talos", 10);
    expect(hist.entries).toHaveLength(1);
    expect(queryImportedBrowserHistoryMock).toHaveBeenCalledWith({
      query: "talos",
      limit: 10,
      actorCredentials: { credential: { type: "existing_session_token", token: "tok-123" } },
    });
  });

  it("disables unavailable categories and excludes them from the submitted selection", async () => {
    const partialSource: BrowserImportSource = {
      profileId: "profile-aaaaaaaaaaaaaaaaaaaaaaaa",
      browserFamily: "firefox",
      browserName: "Firefox",
      profileName: "default",
      isRunning: false,
      available: { passwords: false, cookies: true, history: true, extensions: false },
    };
    listBrowserImportSources.mockResolvedValueOnce({ status: "success", data: { sources: [partialSource] } });
    importBrowserData.mockResolvedValueOnce({
      status: "success",
      data: {
        profileId: partialSource.profileId,
        browserName: "Firefox",
        profileName: "default",
        items: {
          passwords: { category: "passwords", status: "skipped", importedCount: 0, skippedCount: 0 },
          cookies: { category: "cookies", status: "imported", importedCount: 2, skippedCount: 0 },
          history: { category: "history", status: "imported", importedCount: 3, skippedCount: 0 },
          extensions: { category: "extensions", status: "skipped", importedCount: 0, skippedCount: 0 },
        },
      },
    });

    const user = userEvent.setup();
    renderWithI18n(<BrowserImportDialog onOpenChange={() => {}} open />);

    await screen.findByText("Close Firefox completely before importing");
    expect(screen.getByRole("switch", { name: "Saved passwords" })).toBeDisabled();
    expect(screen.getByRole("switch", { name: "Saved passwords" })).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("switch", { name: "Extensions" })).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Import" }));
    await waitFor(() => {
      expect(importBrowserData).toHaveBeenCalledWith({
        profileId: partialSource.profileId,
        selection: { passwords: false, cookies: true, history: true, extensions: false },
        actorCredentials: { credential: { type: "existing_session_token", token: "tok-123" } },
      });
    });

    await user.click(screen.getByRole("switch", { name: "Cookies" }));
    await user.click(screen.getByRole("switch", { name: "Browsing history" }));
    expect(screen.getByRole("button", { name: "Import" })).toBeDisabled();
  });
});
