import { createCipheriv, pbkdf2Sync } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BrowserImportService } from "./service";
import { withSqliteSnapshot } from "./sqlite-reader";
import type { SafeStorageAdapter } from "./store";

function encryptLinuxV10(plaintext: string): Buffer {
  const key = pbkdf2Sync("peanuts", "saltysalt", 1, 16, "sha1");
  const cipher = createCipheriv("aes-128-cbc", key, Buffer.alloc(16, 0x20));
  return Buffer.concat([Buffer.from("v10", "utf8"), cipher.update(Buffer.from(plaintext, "utf8")), cipher.final()]);
}

function createFakeSafeStorage(backend?: string): SafeStorageAdapter {
  return {
    isEncryptionAvailable: () => true,
    getSelectedStorageBackend: backend ? () => backend : undefined,
    encryptString: (plain) => Buffer.from(`enc:${Buffer.from(plain, "utf8").toString("base64")}`, "utf8"),
    decryptString: (buf) => Buffer.from(buf.toString("utf8").slice(4), "base64").toString("utf8"),
  };
}

function createLinuxChromeProfile(homeDir: string): string {
  const userDataDir = path.join(homeDir, ".config", "google-chrome");
  const profileDir = path.join(userDataDir, "Default");
  mkdirSync(profileDir, { recursive: true });
  writeFileSync(
    path.join(userDataDir, "Local State"),
    JSON.stringify({ profile: { info_cache: { Default: { name: "LinuxUser" } } } }),
  );
  return profileDir;
}

describe("BrowserImport P1/P2 Codex review hardening", () => {
  let rootDir: string;
  let accountRoot: string;

  beforeEach(() => {
    rootDir = mkdtempSync(path.join(tmpdir(), "talos-import-sec-"));
    accountRoot = path.join(rootDir, "userData", "browser", "acct-sec");
    mkdirSync(accountRoot, { recursive: true });
  });

  afterEach(() => {
    rmSync(rootDir, { recursive: true, force: true });
  });

  it("rejects Linux basic_text and unknown safeStorage backends and allows gnome_libsecret", async () => {
    const profileDir = createLinuxChromeProfile(rootDir);
    const loginDb = new DatabaseSync(path.join(profileDir, "Login Data"));
    loginDb.exec("CREATE TABLE logins (origin_url TEXT, action_url TEXT, username_value TEXT, password_value BLOB, date_created INTEGER);");
    loginDb.prepare("INSERT INTO logins VALUES ('https://vault.test', '', 'alice', ?, 13380000000000000)").run(encryptLinuxV10("pw-linux"));
    loginDb.close();

    for (const badBackend of ["basic_text", "unknown"]) {
      const service = new BrowserImportService({
        getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
        listProcesses: () => Promise.resolve([]),
        getAccountRoot: () => accountRoot,
        getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
        safeStorage: createFakeSafeStorage(badBackend),
      });
      const { sources } = await service.listSources();
      const res = await service.importData("alice", sources[0].profileId, {
        passwords: true, cookies: false, history: false, extensions: false,
      });
      expect(res.items.passwords).toMatchObject({ status: "error", warningCode: "safe_storage_unavailable" });
      expect(existsSync(path.join(accountRoot, "imported-passwords.vault"))).toBe(false);
    }

    const okService = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
      safeStorage: createFakeSafeStorage("gnome_libsecret"),
    });
    const { sources } = await okService.listSources();
    const okRes = await okService.importData("alice", sources[0].profileId, {
      passwords: true, cookies: false, history: false, extensions: false,
    });
    expect(okRes.items.passwords).toMatchObject({ status: "imported", importedCount: 1 });

    // Read-side password lookup respects origin scoping & backend security
    const matches = await okService.lookupPasswords("alice", "https://vault.test/login");
    expect(matches).toEqual([expect.objectContaining({ username: "alice", password: "pw-linux" })]);
    expect(await okService.lookupPasswords("alice", "https://other.test/")).toEqual([]);
    expect(await okService.lookupPasswords("alice", "javascript:alert(1)")).toEqual([]);
  });

  it("skips partitioned Chromium cookies (top_frame_site_key) and containerized Firefox cookies (originAttributes)", async () => {
    const profileDir = createLinuxChromeProfile(rootDir);
    const cookiesDb = new DatabaseSync(path.join(profileDir, "Cookies"));
    cookiesDb.exec(`
      CREATE TABLE cookies (
        host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
        expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER,
        top_frame_site_key TEXT, has_cross_site_ancestor INTEGER
      );
    `);
    const futureUnix = Math.floor(Date.now() / 1000) + 86_400 * 30;
    const futureWebkit = (BigInt(futureUnix) + 11_644_473_600n) * 1_000_000n;
    cookiesDb.prepare("INSERT INTO cookies VALUES ('.ok.test', 'normal', 'v1', NULL, '/', ?, 1, 1, 1, '', 0)").run(futureWebkit);
    cookiesDb.prepare("INSERT INTO cookies VALUES ('.chips.test', 'part', 'v2', NULL, '/', ?, 1, 1, 0, 'https://top.test', 1)").run(futureWebkit);
    cookiesDb.close();

    const ffRoot = path.join(rootDir, ".mozilla", "firefox");
    const ffProfile = path.join(ffRoot, "p1.default");
    mkdirSync(ffProfile, { recursive: true });
    writeFileSync(path.join(ffRoot, "profiles.ini"), "[Profile0]\nName=default\nIsRelative=1\nPath=p1.default\n");
    const ffCookies = new DatabaseSync(path.join(ffProfile, "cookies.sqlite"));
    ffCookies.exec(`
      CREATE TABLE moz_cookies (
        host TEXT, name TEXT, value TEXT, path TEXT, expiry INTEGER,
        isSecure INTEGER, isHttpOnly INTEGER, sameSite INTEGER, originAttributes TEXT
      );
    `);
    ffCookies.prepare("INSERT INTO moz_cookies VALUES ('.ff.test', 'default_c', 'ok', '/', ?, 1, 1, 1, '')").run(futureUnix);
    ffCookies.prepare("INSERT INTO moz_cookies VALUES ('.ff.test', 'container_c', 'secret', '/', ?, 1, 1, 1, '^userContextId=2')").run(futureUnix);
    ffCookies.close();

    const setCookie = vi.fn().mockResolvedValue(undefined);
    const flushStore = vi.fn().mockResolvedValue(undefined);
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: setCookie, flushStore } }),
      safeStorage: createFakeSafeStorage("gnome_libsecret"),
    });

    const { sources } = await service.listSources();
    const chromeSource = sources.find((s) => s.browserFamily === "chrome")!;
    const ffSource = sources.find((s) => s.browserFamily === "firefox")!;

    const chromeRes = await service.importData("alice", chromeSource.profileId, {
      passwords: false, cookies: true, history: false, extensions: false,
    });
    expect(chromeRes.items.cookies).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 1 });
    expect(setCookie).toHaveBeenCalledWith(expect.objectContaining({ name: "normal" }));
    expect(setCookie).not.toHaveBeenCalledWith(expect.objectContaining({ name: "part" }));

    setCookie.mockClear();
    const ffRes = await service.importData("alice", ffSource.profileId, {
      passwords: false, cookies: true, history: false, extensions: false,
    });
    expect(ffRes.items.cookies).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 1 });
    expect(setCookie).toHaveBeenCalledWith(expect.objectContaining({ name: "default_c" }));
    expect(setCookie).not.toHaveBeenCalledWith(expect.objectContaining({ name: "container_c" }));
  });

  it("imports only enabled extensions and preserves existing working extension if replacement fails to load", async () => {
    const profileDir = createLinuxChromeProfile(rootDir);
    const enabledId = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const disabledId = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const unknownId = "cccccccccccccccccccccccccccccccc";

    for (const [id, name, ver] of [
      [enabledId, "Enabled Ext", "1.0.0"],
      [disabledId, "Disabled Ext", "1.0.0"],
      [unknownId, "Unknown Ext", "1.0.0"],
    ]) {
      const dir = path.join(profileDir, "Extensions", id, ver);
      mkdirSync(dir, { recursive: true });
      writeFileSync(path.join(dir, "manifest.json"), JSON.stringify({ manifest_version: 3, name, version: ver }));
    }
    writeFileSync(
      path.join(profileDir, "Preferences"),
      JSON.stringify({
        extensions: {
          settings: {
            [enabledId]: { state: 1, disable_reasons: 0, path: `${enabledId}/1.0.0` },
            [disabledId]: { state: 0, disable_reasons: 1, path: `${disabledId}/1.0.0` },
          },
        },
      }),
    );

    const loadExtension = vi.fn().mockResolvedValue({});
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() }, extensions: { loadExtension } }),
      safeStorage: createFakeSafeStorage("gnome_libsecret"),
    });

    const { sources } = await service.listSources();
    const first = await service.importData("alice", sources[0].profileId, {
      passwords: false, cookies: false, history: false, extensions: true,
    });
    expect(first.items.extensions).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 2 });
    expect(existsSync(path.join(accountRoot, "extensions", enabledId, "1.0.0", "manifest.json"))).toBe(true);
    expect(existsSync(path.join(accountRoot, "extensions", disabledId))).toBe(false);
    expect(existsSync(path.join(accountRoot, "extensions", unknownId))).toBe(false);

    // Upgrade enabled extension to 2.0.0 that fails loadExtension -> v1.0.0 and index must remain intact!
    const v2Dir = path.join(profileDir, "Extensions", enabledId, "2.0.0");
    mkdirSync(v2Dir, { recursive: true });
    writeFileSync(path.join(v2Dir, "manifest.json"), JSON.stringify({ manifest_version: 3, name: "Enabled Ext v2", version: "2.0.0" }));
    writeFileSync(
      path.join(profileDir, "Preferences"),
      JSON.stringify({
        extensions: {
          settings: {
            [enabledId]: { state: 1, disable_reasons: 0, path: `${enabledId}/2.0.0` },
            [disabledId]: { state: 0, disable_reasons: 1, path: `${disabledId}/1.0.0` },
          },
        },
      }),
    );
    loadExtension.mockRejectedValueOnce(new Error("Unsupported API in v2"));

    const second = await service.importData("alice", sources[0].profileId, {
      passwords: false, cookies: false, history: false, extensions: true,
    });
    expect(second.items.extensions).toMatchObject({ status: "error", importedCount: 0, skippedCount: 3 });
    expect(existsSync(path.join(accountRoot, "extensions", enabledId, "1.0.0", "manifest.json"))).toBe(true);
    expect(existsSync(path.join(accountRoot, "extensions", enabledId, "2.0.0"))).toBe(false);
    const index = JSON.parse(readFileSync(path.join(accountRoot, "imported-extensions.json"), "utf8")) as {
      extensions: Array<{ id: string; version: string }>;
    };
    expect(index.extensions).toEqual([expect.objectContaining({ id: enabledId, version: "1.0.0" })]);
  });

  it("blocks import with ServiceUnavailable when process enumeration fails, fails snapshot on bad -wal, and queries history", async () => {
    const profileDir = createLinuxChromeProfile(rootDir);
    const historyPath = path.join(profileDir, "History");
    const historyDb = new DatabaseSync(historyPath);
    historyDb.exec("CREATE TABLE urls (url TEXT, title TEXT, visit_count INTEGER, last_visit_time INTEGER);");
    historyDb.prepare("INSERT INTO urls VALUES ('https://alpha.test/docs', 'Alpha Docs', 4, 13380000000000000)").run();
    historyDb.prepare("INSERT INTO urls VALUES ('https://beta.test/home', 'Beta Home', 2, 13370000000000000)").run();
    historyDb.close();

    let failProcesses = false;
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "linux", home: rootDir, env: {} }),
      listProcesses: () => (failProcesses ? Promise.reject(new Error("ps unavailable")) : Promise.resolve([])),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
      safeStorage: createFakeSafeStorage("gnome_libsecret"),
    });

    const { sources } = await service.listSources();
    failProcesses = true;
    await expect(
      service.importData("alice", sources[0].profileId, {
        passwords: false, cookies: false, history: true, extensions: false,
      }),
    ).rejects.toSatisfy((err: unknown) => err instanceof TalosApiError && err.apiError.code === AppProtocol.ErrorCode.ServiceUnavailable);

    // Import succeeds when process check works, and queryHistory filters properly
    failProcesses = false;
    await service.importData("alice", sources[0].profileId, {
      passwords: false, cookies: false, history: true, extensions: false,
    });
    const queried = await service.queryHistory("alice", { query: "alpha", limit: 10 });
    expect(queried.entries).toEqual([expect.objectContaining({ url: "https://alpha.test/docs", title: "Alpha Docs" })]);

    // Existing -wal symlink must fail the SQLite snapshot instead of opening an incomplete DB
    symlinkSync(historyPath, `${historyPath}-wal`);
    await expect(withSqliteSnapshot(historyPath, () => "should-not-run")).rejects.toThrow();
  });
});
