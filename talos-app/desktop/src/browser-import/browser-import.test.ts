import { createCipheriv, createHash, pbkdf2Sync, randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BROWSER_CATALOG } from "./catalog";
import type { OsSecretProvider } from "./crypto";
import { loadPersistedBrowserExtensions } from "./extensions-importer";
import type { BrowserSessionAdapter } from "./importers";
import type { SafeStorageAdapter } from "./store";
import { isBrowserRunning } from "./process-guard";
import { BrowserImportService } from "./service";

const MAC_KEYCHAIN_SECRET = "synthetic-test-secret";
const WIN_MASTER_KEY = Buffer.alloc(32, 0x42);

function encryptMacV10(plaintext: Buffer): Buffer {
  const key = pbkdf2Sync(MAC_KEYCHAIN_SECRET, "saltysalt", 1003, 16, "sha1");
  const cipher = createCipheriv("aes-128-cbc", key, Buffer.alloc(16, 0x20));
  return Buffer.concat([Buffer.from("v10", "utf8"), cipher.update(plaintext), cipher.final()]);
}

function encryptWinV10(plaintext: Buffer): Buffer {
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", WIN_MASTER_KEY, iv);
  const body = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  return Buffer.concat([Buffer.from("v10", "utf8"), iv, body, cipher.getAuthTag()]);
}

function createFakeSafeStorage(available = true): SafeStorageAdapter {
  return {
    isEncryptionAvailable: () => available,
    encryptString: (plain) => Buffer.from(`enc:${Buffer.from(plain, "utf8").toString("base64")}`, "utf8"),
    decryptString: (buf) => {
      const text = buf.toString("utf8");
      if (!text.startsWith("enc:")) throw new Error("Invalid fixture ciphertext");
      return Buffer.from(text.slice(4), "base64").toString("utf8");
    },
  };
}

function createSecretProvider(): OsSecretProvider {
  return {
    getMacKeychainSecret: (service) => (service === "Chrome Safe Storage" ? MAC_KEYCHAIN_SECRET : null),
    getLinuxSecret: () => "peanuts",
    unprotectWindowsDpapi: () => WIN_MASTER_KEY,
  };
}

function buildSyntheticChromeFixture(homeDir: string, platform: NodeJS.Platform): string {
  const userDataDir =
    platform === "darwin"
      ? path.join(homeDir, "Library", "Application Support", "Google", "Chrome")
      : path.join(homeDir, "AppData", "Local", "Google", "Chrome", "User Data");
  const profileDir = path.join(userDataDir, "Default");
  mkdirSync(path.join(profileDir, "Network"), { recursive: true });
  const localState: Record<string, unknown> = {
    profile: { info_cache: { Default: { name: "whoami" } } },
  };
  if (platform === "win32") {
    localState.os_crypt = {
      encrypted_key: Buffer.concat([Buffer.from("DPAPI"), Buffer.from("dpapi-blob")]).toString("base64"),
    };
  }
  writeFileSync(path.join(userDataDir, "Local State"), JSON.stringify(localState));

  const cookiesDb = new DatabaseSync(path.join(profileDir, "Network", "Cookies"));
  cookiesDb.exec(`
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
    CREATE TABLE cookies (
      host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB,
      path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER
    );
  `);
  cookiesDb.prepare("INSERT INTO meta VALUES ('version', '24')").run();
  const hostHash = createHash("sha256").update(".example.com", "utf8").digest();
  const cookiePlain = Buffer.concat([hostHash, Buffer.from("session-abc", "utf8")]);
  const encryptedCookie = platform === "darwin" ? encryptMacV10(cookiePlain) : encryptWinV10(cookiePlain);
  const futureUnix = Math.floor(Date.now() / 1000) + 86_400 * 30;
  const webkitExpiry = (BigInt(futureUnix) + 11_644_473_600n) * 1_000_000n;
  cookiesDb
    .prepare("INSERT INTO cookies VALUES (?, ?, '', ?, '/', ?, 1, 1, 1)")
    .run(".example.com", "sid", encryptedCookie, webkitExpiry);
  if (platform === "win32") {
    cookiesDb
      .prepare("INSERT INTO cookies VALUES (?, ?, '', ?, '/', ?, 1, 1, 1)")
      .run(".appbound.test", "ab", Buffer.from("v20encrypted-app-bound"), webkitExpiry);
  }
  cookiesDb.close();

  const historyDb = new DatabaseSync(path.join(profileDir, "History"));
  historyDb.exec(`
    CREATE TABLE urls (url TEXT, title TEXT, visit_count INTEGER, last_visit_time INTEGER);
  `);
  historyDb
    .prepare("INSERT INTO urls VALUES (?, ?, ?, ?)")
    .run("https://talos.example/docs", "Talos Docs", 5, 13_380_000_000_000_000n);
  historyDb
    .prepare("INSERT INTO urls VALUES (?, ?, ?, ?)")
    .run("chrome://settings", "Settings", 1, 13_380_000_000_000_000n);
  historyDb.close();

  const loginDb = new DatabaseSync(path.join(profileDir, "Login Data"));
  loginDb.exec(`
    CREATE TABLE logins (
      origin_url TEXT, action_url TEXT, username_value TEXT, password_value BLOB, date_created INTEGER
    );
  `);
  const encPass =
    platform === "darwin"
      ? encryptMacV10(Buffer.from("s3cr3t-pass", "utf8"))
      : encryptWinV10(Buffer.from("s3cr3t-pass", "utf8"));
  loginDb
    .prepare("INSERT INTO logins VALUES (?, ?, ?, ?, ?)")
    .run("https://talos.example", "https://talos.example/login", "alice@example.com", encPass, 13_380_000_000_000_000n);
  loginDb.close();

  const extDir = path.join(profileDir, "Extensions", "abcdefghijklmnopabcdefghijklmnop", "1.2.3");
  mkdirSync(path.join(extDir, "_locales", "en"), { recursive: true });
  writeFileSync(
    path.join(profileDir, "Preferences"),
    JSON.stringify({
      extensions: {
        settings: {
          abcdefghijklmnopabcdefghijklmnop: { state: 1, path: "abcdefghijklmnopabcdefghijklmnop/1.2.3" },
        },
      },
    }),
  );
  writeFileSync(
    path.join(extDir, "manifest.json"),
    JSON.stringify({ manifest_version: 3, name: "__MSG_appName__", version: "1.2.3", default_locale: "en" }),
  );
  writeFileSync(
    path.join(extDir, "_locales", "en", "messages.json"),
    JSON.stringify({ appName: { message: "Synthetic Helper" } }),
  );
  return profileDir;
}

function buildSyntheticFirefoxFixture(homeDir: string): void {
  const ffRoot = path.join(homeDir, "Library", "Application Support", "Firefox");
  const profileDir = path.join(ffRoot, "Profiles", "abc123.default-release");
  mkdirSync(profileDir, { recursive: true });
  writeFileSync(
    path.join(ffRoot, "profiles.ini"),
    "[Profile0]\nName=default-release\nIsRelative=1\nPath=Profiles/abc123.default-release\n",
  );
  const cookiesDb = new DatabaseSync(path.join(profileDir, "cookies.sqlite"));
  cookiesDb.exec(`
    CREATE TABLE moz_cookies (
      host TEXT, name TEXT, value TEXT, path TEXT, expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER, sameSite INTEGER
    );
  `);
  const futureFfExpiry = Math.floor(Date.now() / 1000) + 86_400 * 30;
  cookiesDb.prepare("INSERT INTO moz_cookies VALUES ('.mozilla.test', 'ff_sid', 'plain-val', '/', ?, 1, 1, 1)").run(futureFfExpiry);
  cookiesDb.close();
  const placesDb = new DatabaseSync(path.join(profileDir, "places.sqlite"));
  placesDb.exec(`CREATE TABLE moz_places (url TEXT, title TEXT, visit_count INTEGER, last_visit_date INTEGER);`);
  placesDb.prepare("INSERT INTO moz_places VALUES ('https://mozilla.test/', 'Mozilla', 3, 1750000000000000)").run();
  placesDb.close();
}

describe("BrowserImportService", () => {
  let rootDir: string;
  let accountRoot: string;

  beforeEach(() => {
    rootDir = mkdtempSync(path.join(tmpdir(), "talos-import-test-"));
    accountRoot = path.join(rootDir, "userData", "browser", "acct-hash");
    mkdirSync(accountRoot, { recursive: true });
  });

  afterEach(() => {
    rmSync(rootDir, { recursive: true, force: true });
  });

  it("matches running browsers accurately without false positives on unrelated process names", () => {
    const arc = BROWSER_CATALOG.find((item) => item.family === "arc")!;
    const chrome = BROWSER_CATALOG.find((item) => item.family === "chrome")!;
    expect(isBrowserRunning(arc, [{ name: "searchd", cmd: "/usr/sbin/searchd --archive" }], "darwin")).toBe(false);
    expect(isBrowserRunning(arc, [{ name: "Arc", cmd: "/Applications/Arc.app/Contents/MacOS/Arc" }], "darwin")).toBe(true);
    expect(isBrowserRunning(chrome, [{ name: "Google Chrome Helper (Renderer)" }], "darwin")).toBe(true);
    expect(isBrowserRunning(chrome, [{ name: "talos-desktop" }], "darwin")).toBe(false);
  });

  it("discovers synthetic Chrome profile with opaque ID, blocks while running, and imports all 4 categories on macOS", async () => {
    buildSyntheticChromeFixture(rootDir, "darwin");
    const cookiesSet = vi.fn().mockResolvedValue(undefined);
    const flushStore = vi.fn().mockResolvedValue(undefined);
    const loadExtension = vi.fn().mockResolvedValue({});
    const sessionAdapter: BrowserSessionAdapter = {
      cookies: { set: cookiesSet, flushStore },
      extensions: { loadExtension },
    };
    const safeStorage = createFakeSafeStorage(true);
    let running = true;

    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "darwin", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve(running ? [{ name: "Google Chrome" }] : []),
      getAccountRoot: () => accountRoot,
      getSession: () => sessionAdapter,
      safeStorage,
      secretProvider: createSecretProvider(),
    });

    const { sources } = await service.listSources();
    expect(sources).toHaveLength(1);
    expect(sources[0]).toMatchObject({
      browserFamily: "chrome",
      browserName: "Google Chrome",
      profileName: "whoami",
      isRunning: true,
      available: { passwords: true, cookies: true, history: true, extensions: true },
    });
    expect(sources[0].profileId).toMatch(/^profile-[a-f0-9]{24}$/);
    expect(sources[0].profileId).not.toContain(rootDir);

    await expect(
      service.importData("alice", sources[0].profileId, {
        passwords: true, cookies: true, history: true, extensions: true,
      }),
    ).rejects.toThrow("Close Google Chrome completely before importing.");

    running = false;
    const result = await service.importData("alice", sources[0].profileId, {
      passwords: true, cookies: true, history: true, extensions: true,
    });
    expect(result.items.cookies).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 0 });
    expect(result.items.history).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 1 });
    expect(result.items.passwords).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 0 });
    expect(result.items.extensions).toMatchObject({ status: "imported", importedCount: 1, skippedCount: 0 });

    expect(cookiesSet).toHaveBeenCalledWith(expect.objectContaining({
      url: "https://example.com/",
      domain: ".example.com",
      name: "sid",
      value: "session-abc",
      secure: true,
      httpOnly: true,
      sameSite: "lax",
    }));
    expect(flushStore).toHaveBeenCalledOnce();
    expect(loadExtension).toHaveBeenCalledOnce();

    const historyFile = JSON.parse(readFileSync(path.join(accountRoot, "imported-history.json"), "utf8")) as {
      entries: Array<{ url: string; title: string }>;
    };
    expect(historyFile.entries).toEqual([expect.objectContaining({ url: "https://talos.example/docs", title: "Talos Docs" })]);

    const rawVault = readFileSync(path.join(accountRoot, "imported-passwords.vault"));
    expect(rawVault.toString("utf8")).not.toContain("s3cr3t-pass");
    const decryptedVault = JSON.parse(safeStorage.decryptString(rawVault)) as {
      entries: Array<{ username: string; password: string }>;
    };
    expect(decryptedVault.entries).toEqual([expect.objectContaining({ username: "alice@example.com", password: "s3cr3t-pass" })]);

    const extIndex = JSON.parse(readFileSync(path.join(accountRoot, "imported-extensions.json"), "utf8")) as {
      extensions: Array<{ name: string; version: string; loaded: boolean }>;
    };
    expect(extIndex.extensions).toEqual([expect.objectContaining({ name: "Synthetic Helper", version: "1.2.3", loaded: true })]);

    const bootLoad = vi.fn().mockResolvedValue({});
    await loadPersistedBrowserExtensions(accountRoot, { extensions: { loadExtension: bootLoad } as never });
    expect(bootLoad).toHaveBeenCalledOnce();
  });

  it("handles Windows AES-GCM, reports v20 App-Bound Encryption warning, and refuses plaintext password storage", async () => {
    buildSyntheticChromeFixture(rootDir, "win32");
    const cookiesSet = vi.fn().mockResolvedValue(undefined);
    const flushStore = vi.fn().mockResolvedValue(undefined);
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({
        platform: "win32",
        home: rootDir,
        env: { LOCALAPPDATA: path.join(rootDir, "AppData", "Local") },
      }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: cookiesSet, flushStore } }),
      safeStorage: createFakeSafeStorage(false),
      secretProvider: createSecretProvider(),
    });

    const { sources } = await service.listSources();
    const result = await service.importData("alice", sources[0].profileId, {
      passwords: true, cookies: true, history: false, extensions: false,
    });
    expect(result.items.cookies).toMatchObject({
      status: "imported",
      importedCount: 1,
      skippedCount: 1,
      warningCode: "app_bound_encryption",
    });
    expect(result.items.passwords).toMatchObject({
      status: "unsupported",
      importedCount: 0,
      warningCode: "safe_storage_unavailable",
    });
    expect(existsSync(path.join(accountRoot, "imported-passwords.vault"))).toBe(false);
  });

  it("imports Firefox cookies and history while reporting passwords and extensions unsupported", async () => {
    buildSyntheticFirefoxFixture(rootDir);
    const cookiesSet = vi.fn().mockResolvedValue(undefined);
    const flushStore = vi.fn().mockResolvedValue(undefined);
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "darwin", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: cookiesSet, flushStore } }),
      safeStorage: createFakeSafeStorage(true),
      secretProvider: createSecretProvider(),
    });

    const { sources } = await service.listSources();
    expect(sources[0]).toMatchObject({ browserFamily: "firefox", profileName: "default-release" });
    const result = await service.importData("alice", sources[0].profileId, {
      passwords: true, cookies: true, history: true, extensions: true,
    });
    expect(result.items.cookies).toMatchObject({ status: "imported", importedCount: 1 });
    expect(result.items.history).toMatchObject({ status: "imported", importedCount: 1 });
    expect(result.items.passwords).toMatchObject({ status: "unsupported", warningCode: "unsupported_browser" });
    expect(result.items.extensions).toMatchObject({ status: "unsupported", warningCode: "unsupported_browser" });
  });
});
