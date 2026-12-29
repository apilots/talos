import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BROWSER_CATALOG } from "./catalog";
import { BrowserDecryptError, createChromiumDecryptor, type OsSecretProvider } from "./crypto";
import { loadPersistedBrowserExtensions } from "./extensions-importer";
import type { SafeStorageAdapter } from "./store";
import { isBrowserRunning } from "./process-guard";
import { BrowserImportService } from "./service";

function createChromeProfile(homeDir: string): string {
  const userDataDir = path.join(homeDir, "Library", "Application Support", "Google", "Chrome");
  const profileDir = path.join(userDataDir, "Default");
  mkdirSync(profileDir, { recursive: true });
  writeFileSync(
    path.join(userDataDir, "Local State"),
    JSON.stringify({ profile: { info_cache: { Default: { name: "Test" } } } }),
  );
  return profileDir;
}

function createFakeSafeStorage(options: { available?: boolean; failDecrypt?: boolean } = {}): SafeStorageAdapter {
  const available = options.available ?? true;
  return {
    isEncryptionAvailable: () => available,
    encryptString: (plain) => Buffer.from(`enc:${Buffer.from(plain, "utf8").toString("base64")}`, "utf8"),
    decryptString: (buf) => {
      if (options.failDecrypt) throw new Error("Keychain locked");
      const text = buf.toString("utf8");
      if (!text.startsWith("enc:")) throw new Error("Invalid vault");
      return Buffer.from(text.slice(4), "base64").toString("utf8");
    },
  };
}

describe("BrowserImport edge cases & review regressions", () => {
  let rootDir: string;
  let accountRoot: string;

  beforeEach(() => {
    rootDir = mkdtempSync(path.join(tmpdir(), "talos-import-edge-"));
    accountRoot = path.join(rootDir, "userData", "browser", "acct-edge");
    mkdirSync(accountRoot, { recursive: true });
  });

  afterEach(() => {
    rmSync(rootDir, { recursive: true, force: true });
  });

  it("enforces exact macOS executable boundaries so Canary/Beta and Archive Utility do not false-match", () => {
    const chrome = BROWSER_CATALOG.find((item) => item.family === "chrome")!;
    const arc = BROWSER_CATALOG.find((item) => item.family === "arc")!;

    expect(
      isBrowserRunning(
        chrome,
        [
          { name: "Google Chrome Canary", cmd: "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary --flag" },
          { name: "Google Chrome Beta", cmd: "/Applications/Google Chrome Beta.app/Contents/MacOS/Google Chrome Beta" },
          { name: "Google Chrome Canary Helper", cmd: "/Applications/Google Chrome Canary.app/Contents/Frameworks/Helper.app/Contents/MacOS/Google Chrome Canary Helper" },
        ],
        "darwin",
      ),
    ).toBe(false);

    expect(
      isBrowserRunning(
        arc,
        [
          { name: "Archive Utility", cmd: "/System/Library/CoreServices/Applications/Archive Utility.app/Contents/MacOS/Archive Utility" },
          { name: "Archiver", cmd: "/Applications/Archiver.app/Contents/MacOS/Archiver --open" },
        ],
        "darwin",
      ),
    ).toBe(false);

    expect(
      isBrowserRunning(
        chrome,
        [{ name: "helper", cmd: "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --profile-directory=Default" }],
        "darwin",
      ),
    ).toBe(true);

    expect(
      isBrowserRunning(
        arc,
        [{ name: "Arc", cmd: "/Applications/Arc.app/Contents/MacOS/Arc --flag" }],
        "darwin",
      ),
    ).toBe(true);
  });

  it("isolates a corrupted category DB without leaking paths and still imports other selected categories", async () => {
    const profileDir = createChromeProfile(rootDir);
    writeFileSync(path.join(profileDir, "Login Data"), "not-a-valid-sqlite-file");

    const historyDb = new DatabaseSync(path.join(profileDir, "History"));
    historyDb.exec("CREATE TABLE urls (url TEXT, title TEXT, visit_count INTEGER, last_visit_time INTEGER);");
    historyDb.prepare("INSERT INTO urls VALUES ('https://example.org/', 'Example', 2, 13380000000000000)").run();
    historyDb.close();

    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "darwin", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
      safeStorage: createFakeSafeStorage(),
      secretProvider: { getMacKeychainSecret: () => null, getLinuxSecret: () => null, unprotectWindowsDpapi: () => null },
    });

    const { sources } = await service.listSources();
    const result = await service.importData("alice", sources[0].profileId, {
      passwords: true, cookies: false, history: true, extensions: false,
    });

    expect(result.items.passwords).toMatchObject({
      status: "error",
      importedCount: 0,
      warningCode: "database_unavailable",
    });
    expect(result.items.passwords.warningMessage).not.toContain(rootDir);
    expect(result.items.history).toMatchObject({ status: "imported", importedCount: 1 });
  });

  it("cleans up, omits from index, and counts as skipped when loadExtension fails", async () => {
    const profileDir = createChromeProfile(rootDir);
    const extId = "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
    const extDir = path.join(profileDir, "Extensions", extId, "2.0.0");
    mkdirSync(extDir, { recursive: true });
    writeFileSync(
      path.join(profileDir, "Preferences"),
      JSON.stringify({ extensions: { settings: { [extId]: { state: 1, path: `${extId}/2.0.0` } } } }),
    );
    writeFileSync(path.join(extDir, "manifest.json"), JSON.stringify({ manifest_version: 2, name: "Broken Ext", version: "2.0.0" }));

    const loadExtension = vi.fn().mockRejectedValue(new Error("Unsupported MV2 API"));
    const service = new BrowserImportService({
      getDiscoveryEnvironment: () => ({ platform: "darwin", home: rootDir, env: {} }),
      listProcesses: () => Promise.resolve([]),
      getAccountRoot: () => accountRoot,
      getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() }, extensions: { loadExtension } }),
      safeStorage: createFakeSafeStorage(),
      secretProvider: { getMacKeychainSecret: () => null, getLinuxSecret: () => null, unprotectWindowsDpapi: () => null },
    });

    const { sources } = await service.listSources();
    const result = await service.importData("alice", sources[0].profileId, {
      passwords: false, cookies: false, history: false, extensions: true,
    });

    expect(result.items.extensions).toMatchObject({
      status: "error",
      importedCount: 0,
      skippedCount: 1,
      warningCode: "partial_failure",
    });
    expect(existsSync(path.join(accountRoot, "extensions", extId))).toBe(false);
    expect(existsSync(path.join(accountRoot, "imported-extensions.json"))).toBe(false);

    // Guard loadPersistedBrowserExtensions against any legacy record with loaded: false
    const staleDir = path.join(accountRoot, "extensions", extId, "2.0.0");
    mkdirSync(staleDir, { recursive: true });
    writeFileSync(path.join(staleDir, "manifest.json"), "{}");
    writeFileSync(
      path.join(accountRoot, "imported-extensions.json"),
      JSON.stringify({ version: 1, extensions: [{ id: extId, version: "2.0.0", name: "Broken", path: staleDir, loaded: false }] }),
    );
    const bootLoad = vi.fn();
    await loadPersistedBrowserExtensions(accountRoot, { extensions: { loadExtension: bootLoad } as never });
    expect(bootLoad).not.toHaveBeenCalled();
  });

  it("handles legacy Windows DPAPI blobs and rejects unknown version prefixes or invalid binary bytes", async () => {
    const chrome = BROWSER_CATALOG.find((item) => item.family === "chrome")!;
    const provider: OsSecretProvider = {
      getMacKeychainSecret: () => null,
      getLinuxSecret: () => null,
      unprotectWindowsDpapi: (bytes) =>
        bytes.toString("utf8") === "legacy-dpapi-blob" ? Buffer.from("legacy-secret", "utf8") : null,
    };

    const winDecryptor = createChromiumDecryptor(chrome, rootDir, "win32", provider);
    await expect(winDecryptor.decrypt(Buffer.from("legacy-dpapi-blob"))).resolves.toBe("legacy-secret");
    await expect(winDecryptor.decrypt(Buffer.from("v21future-format"))).rejects.toThrow(BrowserDecryptError);
    await expect(winDecryptor.decrypt(Buffer.from("unrecognized-dpapi"))).rejects.toThrow(BrowserDecryptError);

    const macDecryptor = createChromiumDecryptor(chrome, rootDir, "darwin", provider);
    await expect(macDecryptor.decrypt(Buffer.from("v21future-format"))).rejects.toThrow(BrowserDecryptError);
    await expect(macDecryptor.decrypt(Buffer.from([0xff, 0xfe, 0x00, 0x01]))).rejects.toThrow(BrowserDecryptError);
  });

  it("does not write an empty vault when all passwords fail decryption and never overwrites an unreadable existing vault", async () => {
    const profileDir = createChromeProfile(rootDir);
    const loginDb = new DatabaseSync(path.join(profileDir, "Login Data"));
    loginDb.exec("CREATE TABLE logins (origin_url TEXT, action_url TEXT, username_value TEXT, password_value BLOB, date_created INTEGER);");
    loginDb.prepare("INSERT INTO logins VALUES ('https://a.test', '', 'alice', ?, 13380000000000000)").run(Buffer.from("v10cant-decrypt"));
    loginDb.close();

    const makeService = (safeStorage: SafeStorageAdapter) =>
      new BrowserImportService({
        getDiscoveryEnvironment: () => ({ platform: "darwin", home: rootDir, env: {} }),
        listProcesses: () => Promise.resolve([]),
        getAccountRoot: () => accountRoot,
        getSession: () => ({ cookies: { set: vi.fn(), flushStore: vi.fn() } }),
        safeStorage,
        secretProvider: { getMacKeychainSecret: () => null, getLinuxSecret: () => null, unprotectWindowsDpapi: () => null },
      });

    const service1 = makeService(createFakeSafeStorage());
    const { sources: s1 } = await service1.listSources();
    const res1 = await service1.importData("alice", s1[0].profileId, {
      passwords: true, cookies: false, history: false, extensions: false,
    });
    expect(res1.items.passwords).toMatchObject({ status: "error", importedCount: 0, skippedCount: 1 });
    const vaultPath = path.join(accountRoot, "imported-passwords.vault");
    expect(existsSync(vaultPath)).toBe(false);

    // Pre-existing unreadable vault must remain untouched
    const originalVault = Buffer.from("existing-encrypted-vault-bytes");
    writeFileSync(vaultPath, originalVault);
    const service2 = makeService(createFakeSafeStorage({ failDecrypt: true }));
    const { sources: s2 } = await service2.listSources();
    const res2 = await service2.importData("alice", s2[0].profileId, {
      passwords: true, cookies: false, history: false, extensions: false,
    });
    expect(res2.items.passwords).toMatchObject({ status: "error", warningCode: "safe_storage_unavailable" });
    expect(readFileSync(vaultPath)).toEqual(originalVault);
  });
});
