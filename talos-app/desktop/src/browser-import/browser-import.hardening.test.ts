import { createCipheriv, pbkdf2Sync } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BrowserImportService } from "./service";
import type { SafeStorageAdapter } from "./store";

function encryptLinuxV10(plaintext: string): Buffer {
  const key = pbkdf2Sync("peanuts", "saltysalt", 1, 16, "sha1");
  const cipher = createCipheriv("aes-128-cbc", key, Buffer.alloc(16, 0x20));
  return Buffer.concat([Buffer.from("v10", "utf8"), cipher.update(Buffer.from(plaintext, "utf8")), cipher.final()]);
}

function createFakeSafeStorage(): SafeStorageAdapter {
  return {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: () => "gnome_libsecret",
    encryptString: (plain) => Buffer.from(`enc:${Buffer.from(plain, "utf8").toString("base64")}`, "utf8"),
    decryptString: (buf) => Buffer.from(buf.toString("utf8").slice(4), "base64").toString("utf8"),
  };
}

function createProfile(homeDir: string): string {
  const userDataDir = path.join(homeDir, ".config", "google-chrome");
  const profileDir = path.join(userDataDir, "Default");
  mkdirSync(profileDir, { recursive: true });
  writeFileSync(
    path.join(userDataDir, "Local State"),
    JSON.stringify({ profile: { info_cache: { Default: { name: "Hardening" } } } }),
  );
  return profileDir;
}

describe("BrowserImport final hardening regressions", () => {
  let rootDir: string;
  let accountRoot: string;

  beforeEach(() => {
    rootDir = mkdtempSync(path.join(tmpdir(), "talos-import-hard-"));
    accountRoot = path.join(rootDir, "userData", "browser", "acct-hard");
    mkdirSync(accountRoot, { recursive: true });
  });

  afterEach(() => {
    rmSync(rootDir, { recursive: true, force: true });
  });

  it("imports only the exact enabled extension version from Preferences.path even if a newer unapplied version dir exists", async () => {
    const profileDir = createProfile(rootDir);
    const extId = "dddddddddddddddddddddddddddddddd";
    const v1Dir = path.join(profileDir, "Extensions", extId, "1.0.0");
    const v2Dir = path.join(profileDir, "Extensions", extId, "2.0.0");
    mkdirSync(v1Dir, { recursive: true });
    mkdirSync(v2Dir, { recursive: true });
    writeFileSync(path.join(v1Dir, "manifest.json"), JSON.stringify({ manifest_version: 3, name: "Exact v1", version: "1.0.0" }));
    writeFileSync(path.join(v2Dir, "manifest.json"), JSON.stringify({ manifest_version: 3, name: "Unapplied v2", version: "2.0.0" }));
    writeFileSync(
      path.join(profileDir, "Preferences"),
      JSON.stringify({ extensions: { settings: { [extId]: { state: 1, path: `${extId}/1.0.0` } } } }),
    );

    const loadExtension = vi.fn().mockResolvedValue({});
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() }, extensions: { loadExtension } }),
      safeStorage: createFakeSafeStorage(),
    });

    const { sources } = await service.listSources();
    const res = await service.importData("alice", sources[0].profileId, {
      passwords: false, cookies: false, history: false, extensions: true,
    });
    expect(res.items.extensions).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 0 });
    expect(loadExtension).toHaveBeenCalledWith(expect.stringContaining(path.join(extId, "1.0.0")), { allowFileAccess: false });
    const index = JSON.parse(readFileSync(path.join(accountRoot, "imported-extensions.json"), "utf8")) as {
      extensions: Array<{ version: string; name: string }>;
    };
    expect(index.extensions).toEqual([expect.objectContaining({ version: "1.0.0", name: "Exact v1" })]);
  });

  it("skips already-expired persistent cookies while keeping valid future and session cookies", async () => {
    const profileDir = createProfile(rootDir);
    const nowSec = Math.floor(Date.now() / 1000);
    const pastWebkit = (BigInt(nowSec - 3600) + 11_644_473_600n) * 1_000_000n;
    const futureWebkit = (BigInt(nowSec + 3600) + 11_644_473_600n) * 1_000_000n;

    const cookiesDb = new DatabaseSync(path.join(profileDir, "Cookies"));
    cookiesDb.exec(`
      CREATE TABLE cookies (
        host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
        expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER
      );
    `);
    cookiesDb.prepare("INSERT INTO cookies VALUES ('.ex.test', 'expired', 'old', NULL, '/', ?, 1, 1, 1)").run(pastWebkit);
    cookiesDb.prepare("INSERT INTO cookies VALUES ('.ex.test', 'valid', 'fresh', NULL, '/', ?, 1, 1, 1)").run(futureWebkit);
    cookiesDb.prepare("INSERT INTO cookies VALUES ('.ex.test', 'session_c', 'sess', NULL, '/', 0, 1, 1, 1)").run();
    cookiesDb.close();

    const ffRoot = path.join(rootDir, ".mozilla", "firefox");
    const ffProfile = path.join(ffRoot, "p1.default");
    mkdirSync(ffProfile, { recursive: true });
    writeFileSync(path.join(ffRoot, "profiles.ini"), "[Profile0]\nName=default\nIsRelative=1\nPath=p1.default\n");
    const ffDb = new DatabaseSync(path.join(ffProfile, "cookies.sqlite"));
    ffDb.exec(`
      CREATE TABLE moz_cookies (
        host TEXT, name TEXT, value TEXT, path TEXT, expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER, sameSite INTEGER
      );
    `);
    ffDb.prepare("INSERT INTO moz_cookies VALUES ('.ff.test', 'ff_expired', 'old', '/', ?, 1, 1, 1)").run(nowSec - 120);
    ffDb.prepare("INSERT INTO moz_cookies VALUES ('.ff.test', 'ff_session', 'sess', '/', 0, 1, 1, 1)").run();
    ffDb.close();

    const setCookie = vi.fn().mockResolvedValue(undefined);
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: setCookie, flushStore: vi.fn().mockResolvedValue(undefined) } }),
      safeStorage: createFakeSafeStorage(),
    });

    const { sources } = await service.listSources();
    const chrome = sources.find((s) => s.browserFamily === "chrome")!;
    const ff = sources.find((s) => s.browserFamily === "firefox")!;

    const chromeRes = await service.importData("alice", chrome.profileId, {
      passwords: false, cookies: true, history: false, extensions: false,
    });
    expect(chromeRes.items.cookies).toMatchObject({ status: "imported", importedCount: 2, skippedCount: 1 });
    expect(setCookie).not.toHaveBeenCalledWith(expect.objectContaining({ name: "expired" }));
    expect(setCookie).toHaveBeenCalledWith(expect.objectContaining({ name: "valid" }));
    expect(setCookie).toHaveBeenCalledWith(expect.objectContaining({ name: "session_c" }));

    setCookie.mockClear();
    const ffRes = await service.importData("alice", ff.profileId, {
      passwords: false, cookies: true, history: false, extensions: false,
    });
    expect(ffRes.items.cookies).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 1 });
    expect(setCookie).not.toHaveBeenCalledWith(expect.objectContaining({ name: "ff_expired" }));
    expect(setCookie).toHaveBeenCalledWith(expect.objectContaining({ name: "ff_session" }));
  });

  it("serializes/rejects concurrent imports per account and returns password summaries without raw passwords", async () => {
    const profileDir = createProfile(rootDir);
    const loginDb = new DatabaseSync(path.join(profileDir, "Login Data"));
    loginDb.exec("CREATE TABLE logins (origin_url TEXT, action_url TEXT, username_value TEXT, password_value BLOB, date_created INTEGER);");
    loginDb.prepare("INSERT INTO logins VALUES ('https://app.test', '', 'alice@app.test', ?, 13380000000000000)").run(encryptLinuxV10("top-secret"));
    loginDb.close();

    let releaseProcesses: (() => void) | undefined;
    let blockProcesses = false;
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () =>
        blockProcesses
          ? new Promise((resolve) => { releaseProcesses = () => resolve([]); })
          : Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
      safeStorage: createFakeSafeStorage(),
    });

    const { sources } = await service.listSources();
    blockProcesses = true;
    const firstRun = service.importData("alice", sources[0].profileId, {
      passwords: true, cookies: false, history: false, extensions: false,
    });
    await expect(
      service.importData("alice", sources[0].profileId, {
        passwords: true, cookies: false, history: false, extensions: false,
      }),
    ).rejects.toSatisfy((err: unknown) => err instanceof TalosApiError && err.apiError.code === AppProtocol.ErrorCode.Conflict);

    releaseProcesses?.();
    await expect(firstRun).resolves.toMatchObject({ items: { passwords: { status: "imported", importedCount: 1 } } });

    const { credentials } = await service.lookupPasswordSummaries("alice", "https://app.test/signin");
    expect(credentials).toHaveLength(1);
    expect(credentials[0]).toMatchObject({ originUrl: "https://app.test", username: "alice@app.test" });
    expect("password" in credentials[0]).toBe(false);

    expect(await service.resolvePasswordForFill("bob", credentials[0].id)).toBeNull();
    expect(await service.resolvePasswordForFill("alice", credentials[0].id)).toMatchObject({
      username: "alice@app.test",
      password: "top-secret",
    });
  });
});
