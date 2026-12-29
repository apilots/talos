import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { BaseWindow, WebContentsView } from "electron";
import type { DesktopAppServerController } from "./app-server-controller";

const fixture = vi.hoisted(() => ({
  handlers: new Map<string, (...args: unknown[]) => Promise<unknown>>(),
  workspace: { accepts: vi.fn(), contextVersion: 0, unbind: vi.fn(), bind: vi.fn(), request: vi.fn() },
  fillAccountCredential: vi.fn(),
}));

vi.mock("electron", () => ({
  ipcMain: {
    handle: (name: string, handler: (...args: unknown[]) => Promise<unknown>) =>
      fixture.handlers.set(name, handler),
  },
  BrowserWindow: {},
  shell: {},
  protocol: { handle: vi.fn() },
  safeStorage: { isEncryptionAvailable: () => false, encryptString: vi.fn(), decryptString: vi.fn() },
  session: { fromPartition: vi.fn() },
}));
vi.mock("./browser-host", () => ({
  desktopBrowserHost: {
    workspace: fixture.workspace,
    fillAccountCredential: fixture.fillAccountCredential,
  },
}));

import { desktopWindows } from "./desktop-window";
import { registerDesktopIpcHandlers } from "./desktop-ipc";
import { TALOS_IPC } from "./ipc";

const sender = { mainFrame: {}, isDestroyed: () => false };
const event = { sender, senderFrame: sender.mainFrame };

beforeEach(() => {
  vi.clearAllMocks();
  desktopWindows.clear();
  fixture.handlers.clear();
  vi.spyOn(console, "error").mockImplementation(() => {});
});

afterEach(() => {
  desktopWindows.clear();
  vi.restoreAllMocks();
});

function setup() {
  const invoke = vi.fn<() => Promise<unknown>>(() =>
    Promise.resolve({ user: { user_id: "verified-alice" } }),
  );
  const browserImport = {
    listSources: vi.fn(() =>
      Promise.resolve({
        sources: [
          {
            profileId: "profile-0123456789abcdef01234567",
            browserFamily: "chrome" as const,
            browserName: "Google Chrome",
            profileName: "whoami",
            isRunning: false,
            available: { passwords: true, cookies: true, history: true, extensions: false },
          },
        ],
      }),
    ),
    importData: vi.fn(() =>
      Promise.resolve({
        profileId: "profile-0123456789abcdef01234567",
        browserName: "Google Chrome",
        profileName: "whoami",
        items: {
          passwords: { category: "passwords" as const, status: "imported" as const, importedCount: 2, skippedCount: 0 },
          cookies: { category: "cookies" as const, status: "imported" as const, importedCount: 5, skippedCount: 0 },
          history: { category: "history" as const, status: "imported" as const, importedCount: 10, skippedCount: 0 },
          extensions: { category: "extensions" as const, status: "skipped" as const, importedCount: 0, skippedCount: 0 },
        },
      }),
    ),
    queryHistory: vi.fn(() =>
      Promise.resolve({
        entries: [{ url: "https://talos.example/docs", title: "Talos Docs", visitCount: 3, lastVisitTime: 1750000000000 }],
      }),
    ),
    lookupPasswordSummaries: vi.fn(() =>
      Promise.resolve({
        credentials: [{ id: "cred-0123456789abcdef01234567", originUrl: "https://app.test", username: "alice" }],
      }),
    ),
    resolvePasswordForFill: vi.fn(() =>
      Promise.resolve({ originUrl: "https://app.test", actionUrl: "", username: "alice", password: "pw", dateCreated: 0 }),
    ),
  };

  registerDesktopIpcHandlers(
    { invoke } as unknown as DesktopAppServerController,
    { setAppIcon: vi.fn() },
    { settings: vi.fn(), check: vi.fn(), install: vi.fn() },
    browserImport,
  );
  return {
    invoke,
    browserImport,
    listHandler: fixture.handlers.get(TALOS_IPC.browserImportListSources)!,
    runHandler: fixture.handlers.get(TALOS_IPC.browserImportRun)!,
    historyHandler: fixture.handlers.get(TALOS_IPC.browserImportQueryHistory)!,
    lookupPwHandler: fixture.handlers.get(TALOS_IPC.browserImportLookupPasswords)!,
    fillPwHandler: fixture.handlers.get(TALOS_IPC.browserImportFillPassword)!,
  };
}

it("rejects untrusted senders and subframes for browser import IPC channels", async () => {
  const { invoke, browserImport, listHandler, runHandler } = setup();
  expect(await listHandler(event, { actorCredentials: null })).toMatchObject({ status: "error" });
  expect(
    await runHandler(event, {
      profileId: "profile-0123456789abcdef01234567",
      selection: { passwords: true, cookies: true, history: true, extensions: false },
      actorCredentials: null,
    }),
  ).toMatchObject({ status: "error" });

  desktopWindows.add({ window: {} as BaseWindow, view: { webContents: sender } as unknown as WebContentsView });
  expect(await listHandler({ ...event, senderFrame: {} }, { actorCredentials: null })).toMatchObject({ status: "error" });
  expect(
    await runHandler(
      { ...event, senderFrame: {} },
      {
        profileId: "profile-0123456789abcdef01234567",
        selection: { passwords: true, cookies: true, history: true, extensions: false },
        actorCredentials: null,
      },
    ),
  ).toMatchObject({ status: "error" });
  expect(invoke).not.toHaveBeenCalled();
  expect(browserImport.listSources).not.toHaveBeenCalled();
  expect(browserImport.importData).not.toHaveBeenCalled();
});

it("rejects filesystem paths or malformed selections and resolves user from authenticated actor", async () => {
  const { invoke, browserImport, listHandler, runHandler } = setup();
  desktopWindows.add({ window: {} as BaseWindow, view: { webContents: sender } as unknown as WebContentsView });
  const credentials = { credential: { type: "existing_session_token", token: "tok-1" } };

  expect(
    await runHandler(event, {
      profileId: "/Users/alice/Library/Application Support/Google/Chrome/Default",
      selection: { passwords: true, cookies: true, history: true, extensions: false },
      actorCredentials: credentials,
    }),
  ).toMatchObject({ status: "error", error: { code: "invalidRequest" } });

  expect(
    await runHandler(event, {
      profileId: "profile-0123456789abcdef01234567",
      selection: { passwords: "yes", cookies: true, history: true, extensions: false },
      actorCredentials: credentials,
    }),
  ).toMatchObject({ status: "error", error: { code: "invalidRequest" } });

  expect(invoke).not.toHaveBeenCalled();
  expect(browserImport.importData).not.toHaveBeenCalled();

  expect(await listHandler(event, { actorCredentials: credentials })).toMatchObject({ status: "success" });
  expect(invoke).toHaveBeenCalledWith("user/current", {}, { actorCredentials: credentials });

  const runRes = await runHandler(event, {
    profileId: "profile-0123456789abcdef01234567",
    userId: "forged-bob",
    selection: { passwords: true, cookies: true, history: true, extensions: false },
    actorCredentials: credentials,
  });
  expect(runRes).toMatchObject({ status: "success" });
  expect(browserImport.importData).toHaveBeenCalledWith(
    "verified-alice",
    "profile-0123456789abcdef01234567",
    { passwords: true, cookies: true, history: true, extensions: false },
  );
});

it("guards queryImportedBrowserHistory with feat-050 sender check, validation, and authenticated actor", async () => {
  const { invoke, browserImport, historyHandler } = setup();
  expect(await historyHandler(event, { query: "talos", limit: 10, actorCredentials: null })).toMatchObject({ status: "error" });

  desktopWindows.add({ window: {} as BaseWindow, view: { webContents: sender } as unknown as WebContentsView });
  expect(await historyHandler(event, { limit: 999, actorCredentials: null })).toMatchObject({
    status: "error",
    error: { code: "invalidRequest" },
  });
  expect(invoke).not.toHaveBeenCalled();

  const credentials = { credential: { type: "existing_session_token", token: "tok-h" } };
  const res = await historyHandler(event, { query: "docs", limit: 25, actorCredentials: credentials });
  expect(res).toMatchObject({ status: "success" });
  expect(browserImport.queryHistory).toHaveBeenCalledWith("verified-alice", { query: "docs", limit: 25 });
});

it("guards password lookup and main-process fill IPC without exposing raw passwords", async () => {
  const { browserImport, lookupPwHandler, fillPwHandler } = setup();
  fixture.fillAccountCredential.mockResolvedValueOnce(true);
  desktopWindows.add({ window: {} as BaseWindow, view: { webContents: sender } as unknown as WebContentsView });
  const credentials = { credential: { type: "existing_session_token", token: "tok-pw" } };

  expect(await lookupPwHandler(event, { origin: "file:///etc/passwd", actorCredentials: credentials })).toMatchObject({
    status: "error",
    error: { code: "invalidRequest" },
  });
  const lookedUp = await lookupPwHandler(event, { origin: "https://app.test/login", actorCredentials: credentials });
  expect(lookedUp).toEqual({
    status: "success",
    data: { credentials: [{ id: "cred-0123456789abcdef01234567", originUrl: "https://app.test", username: "alice" }] },
  });

  expect(await fillPwHandler(event, { tabId: "1", credentialId: "bad-id", actorCredentials: credentials })).toMatchObject({
    status: "error",
    error: { code: "invalidRequest" },
  });
  const filled = await fillPwHandler(event, {
    tabId: "1",
    credentialId: "cred-0123456789abcdef01234567",
    actorCredentials: credentials,
  });
  expect(filled).toEqual({ status: "success", data: { filled: true } });
  expect(browserImport.resolvePasswordForFill).toHaveBeenCalledWith("verified-alice", "cred-0123456789abcdef01234567");
  expect(fixture.fillAccountCredential).toHaveBeenCalledWith(
    "verified-alice",
    "1",
    expect.objectContaining({ username: "alice", password: "pw" }),
  );
});
