import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import path from "node:path";
import type { CookiesSetDetails, Session } from "electron";
import type {
  BrowserImportIssueCode,
  BrowserImportItemResult,
  ImportedBrowserHistoryEntry,
} from "@talos/sdk-app-server/desktop";
import { BrowserDecryptError, createChromiumDecryptor, type OsSecretProvider } from "./crypto";
import { resolveChromiumCookiesPath, type DiscoveredBrowserProfile } from "./discovery";
import { withSqliteSnapshot } from "./sqlite-reader";
import {
  isInsecureLinuxStorageBackend,
  writePrivateAtomic,
  type ImportedPasswordEntry,
  type SafeStorageAdapter,
} from "./store";

const WEBKIT_EPOCH_OFFSET_MICROSECONDS = 11_644_473_600_000_000n;
const MAX_HISTORY_ENTRIES = 10_000;
const EVENT_LOOP_YIELD_BATCH = 200;

export interface BrowserSessionAdapter {
  cookies: Pick<Session["cookies"], "set" | "flushStore">;
  extensions?: Pick<Session["extensions"], "loadExtension">;
}

export interface ImportTargetContext {
  accountRoot: string;
  session: BrowserSessionAdapter;
  safeStorage: SafeStorageAdapter;
  platform: NodeJS.Platform;
  secretProvider: OsSecretProvider;
}

function yieldEventLoop(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

function webKitMicrosToUnixSeconds(raw: number | bigint | null | undefined): number | undefined {
  if (raw == null) return undefined;
  const micros = typeof raw === "bigint" ? raw : BigInt(Math.trunc(raw));
  if (micros <= WEBKIT_EPOCH_OFFSET_MICROSECONDS) return undefined;
  return Number((micros - WEBKIT_EPOCH_OFFSET_MICROSECONDS) / 1_000_000n);
}

function webKitMicrosToUnixMs(raw: number | bigint | null | undefined): number {
  if (raw == null) return 0;
  const micros = typeof raw === "bigint" ? raw : BigInt(Math.trunc(raw));
  if (micros <= WEBKIT_EPOCH_OFFSET_MICROSECONDS) return 0;
  return Number((micros - WEBKIT_EPOCH_OFFSET_MICROSECONDS) / 1_000n);
}

function mapSameSite(raw: unknown): CookiesSetDetails["sameSite"] {
  const value = Number(raw);
  if (value === 0) return "no_restriction";
  if (value === 1) return "lax";
  if (value === 2) return "strict";
  return "unspecified";
}

function cookieUrl(hostKey: string, secure: boolean, cookiePath: string): string | null {
  const cleanHost = hostKey.trim().replace(/^\.+/, "");
  if (!cleanHost || /[\s/@\\]/.test(cleanHost)) return null;
  const normalizedPath = cookiePath.startsWith("/") ? cookiePath : "/";
  try {
    return new URL(`${secure ? "https" : "http"}://${cleanHost}${normalizedPath}`).href;
  } catch {
    return null;
  }
}

function isSafeHttpUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

function readTableColumns(db: import("node:sqlite").DatabaseSync, tableName: "cookies" | "moz_cookies"): Set<string> {
  const rows = db.prepare(`PRAGMA table_info(${tableName})`).all() as Array<{ name?: unknown }>;
  return new Set(rows.map((row) => (typeof row.name === "string" ? row.name : "")));
}

function readChromiumDbVersion(db: import("node:sqlite").DatabaseSync): number {
  try {
    const row = db.prepare("SELECT value FROM meta WHERE key = 'version'").get() as { value?: unknown } | undefined;
    return Number(row?.value ?? 0) || 0;
  } catch {
    return 0;
  }
}

export async function importCookies(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  if (profile.spec.engine === "firefox") {
    return importFirefoxCookies(profile, target);
  }
  return importChromiumCookies(profile, target);
}

async function importChromiumCookies(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  const cookiesPath = resolveChromiumCookiesPath(profile.profileDir);
  if (!cookiesPath) {
    return {
      category: "cookies",
      status: "skipped",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "database_unavailable",
      warningMessage: `No cookies database was found in ${profile.spec.displayName}.`,
    };
  }

  const decryptor = createChromiumDecryptor(
    profile.spec,
    profile.userDataDir,
    target.platform,
    target.secretProvider,
  );

  interface RawCookieRow {
    host_key: string;
    name: string;
    value: string;
    encrypted_value: Uint8Array | null;
    path: string;
    expires_utc: number | bigint;
    is_secure: number | bigint;
    is_httponly: number | bigint;
    samesite: number | bigint;
    top_frame_site_key?: string | null;
    has_cross_site_ancestor?: number | bigint | null;
  }

  const { dbVersion, rows } = await withSqliteSnapshot(cookiesPath, (db) => {
    const version = readChromiumDbVersion(db);
    const cols = readTableColumns(db, "cookies");
    const extraCols = [
      cols.has("top_frame_site_key") ? ", top_frame_site_key" : "",
      cols.has("has_cross_site_ancestor") ? ", has_cross_site_ancestor" : "",
    ].join("");
    const results = db
      .prepare(
        `SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, samesite${extraCols} FROM cookies`,
      )
      .all() as unknown as RawCookieRow[];
    return { dbVersion: version, rows: results };
  });

  const nowSeconds = Date.now() / 1000;
  let importedCount = 0;
  let skippedCount = 0;
  let warningCode: BrowserImportIssueCode | null = null;
  let warningMessage: string | null = null;

  for (let idx = 0; idx < rows.length; idx++) {
    if (idx > 0 && idx % EVENT_LOOP_YIELD_BATCH === 0) await yieldEventLoop();
    const row = rows[idx];

    // Never flatten partitioned (CHIPS) cookies into unpartitioned cookies.
    const topFrameSiteKey = typeof row.top_frame_site_key === "string" ? row.top_frame_site_key.trim() : "";
    if (topFrameSiteKey.length > 0 || Boolean(row.has_cross_site_ancestor)) {
      skippedCount++;
      continue;
    }

    // Skip already-expired persistent cookies so they never delete existing valid cookies.
    const expirationDate = webKitMicrosToUnixSeconds(row.expires_utc);
    if (expirationDate !== undefined && expirationDate <= nowSeconds) {
      skippedCount++;
      continue;
    }

    const name = String(row.name ?? "");
    const hostKey = String(row.host_key ?? "");
    if (!name || !hostKey) {
      skippedCount++;
      continue;
    }

    let cookieValue = typeof row.value === "string" ? row.value : "";
    if (!cookieValue && row.encrypted_value && row.encrypted_value.byteLength > 0) {
      try {
        cookieValue = await decryptor.decrypt(row.encrypted_value, {
          stripHostHash: dbVersion >= 24 ? hostKey : undefined,
        });
      } catch (error) {
        skippedCount++;
        if (error instanceof BrowserDecryptError) {
          warningCode ??= error.code;
          warningMessage ??= error.message;
        } else {
          warningCode ??= "decryption_unavailable";
          warningMessage ??= `Some cookies from ${profile.spec.displayName} could not be decrypted.`;
        }
        continue;
      }
    }

    const secure = Boolean(row.is_secure);
    const cookiePath = typeof row.path === "string" && row.path ? row.path : "/";
    const url = cookieUrl(hostKey, secure, cookiePath);
    if (!url) {
      skippedCount++;
      continue;
    }

    const details: CookiesSetDetails = {
      url,
      name,
      value: cookieValue,
      path: cookiePath,
      secure,
      httpOnly: Boolean(row.is_httponly),
      sameSite: mapSameSite(row.samesite),
      ...(hostKey.startsWith(".") ? { domain: hostKey } : {}),
      ...(expirationDate !== undefined ? { expirationDate } : {}),
    };

    try {
      await target.session.cookies.set(details);
      importedCount++;
    } catch {
      skippedCount++;
      warningCode ??= "partial_failure";
      warningMessage ??= "Some cookies could not be written to the built-in browser.";
    }
  }

  if (importedCount > 0) {
    await target.session.cookies.flushStore();
  }

  return {
    category: "cookies",
    status: importedCount > 0 || rows.length === 0 ? "imported" : "error",
    importedCount,
    skippedCount,
    warningCode,
    warningMessage,
  };
}

async function importFirefoxCookies(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  const cookiesPath = path.join(profile.profileDir, "cookies.sqlite");
  if (!existsSync(cookiesPath)) {
    return {
      category: "cookies",
      status: "skipped",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "database_unavailable",
      warningMessage: "No cookies database was found in Firefox.",
    };
  }

  interface FirefoxCookieRow {
    host: string;
    name: string;
    value: string;
    path: string;
    expiry: number | bigint;
    isSecure: number | bigint;
    isHttpOnly: number | bigint;
    sameSite: number | bigint;
    originAttributes?: string | null;
  }

  const rows = await withSqliteSnapshot(cookiesPath, (db) => {
    const cols = readTableColumns(db, "moz_cookies");
    const extraCol = cols.has("originAttributes") ? ", originAttributes" : "";
    return db
      .prepare(`SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite${extraCol} FROM moz_cookies`)
      .all() as unknown as FirefoxCookieRow[];
  });

  const nowSeconds = Date.now() / 1000;
  let importedCount = 0;
  let skippedCount = 0;
  let warningCode: BrowserImportIssueCode | null = null;
  let warningMessage: string | null = null;

  for (let idx = 0; idx < rows.length; idx++) {
    if (idx > 0 && idx % EVENT_LOOP_YIELD_BATCH === 0) await yieldEventLoop();
    const row = rows[idx];

    // Never flatten Firefox Container / First-Party Isolation cookies.
    const originAttrs = typeof row.originAttributes === "string" ? row.originAttributes.trim() : "";
    if (originAttrs.length > 0) {
      skippedCount++;
      continue;
    }

    const expiry = Number(row.expiry ?? 0);
    const expirationDate = Number.isFinite(expiry) && expiry > 0 ? expiry : undefined;
    if (expirationDate !== undefined && expirationDate <= nowSeconds) {
      skippedCount++;
      continue;
    }

    const name = String(row.name ?? "");
    const host = String(row.host ?? "");
    const secure = Boolean(row.isSecure);
    const cookiePath = typeof row.path === "string" && row.path ? row.path : "/";
    const url = cookieUrl(host, secure, cookiePath);
    if (!name || !url) {
      skippedCount++;
      continue;
    }

    const details: CookiesSetDetails = {
      url,
      name,
      value: String(row.value ?? ""),
      path: cookiePath,
      secure,
      httpOnly: Boolean(row.isHttpOnly),
      sameSite: mapSameSite(row.sameSite),
      ...(host.startsWith(".") ? { domain: host } : {}),
      ...(expirationDate !== undefined ? { expirationDate } : {}),
    };

    try {
      await target.session.cookies.set(details);
      importedCount++;
    } catch {
      skippedCount++;
      warningCode ??= "partial_failure";
      warningMessage ??= "Some cookies could not be written to the built-in browser.";
    }
  }

  if (importedCount > 0) {
    await target.session.cookies.flushStore();
  }

  return {
    category: "cookies",
    status: importedCount > 0 || rows.length === 0 ? "imported" : "error",
    importedCount,
    skippedCount,
    warningCode,
    warningMessage,
  };
}

export async function importHistory(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  const dbPath =
    profile.spec.engine === "firefox"
      ? path.join(profile.profileDir, "places.sqlite")
      : path.join(profile.profileDir, "History");

  if (!existsSync(dbPath)) {
    return {
      category: "history",
      status: "skipped",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "database_unavailable",
      warningMessage: `No browsing history database was found in ${profile.spec.displayName}.`,
    };
  }

  const incoming: ImportedBrowserHistoryEntry[] = [];
  let skippedCount = 0;

  await withSqliteSnapshot(dbPath, (db) => {
    if (profile.spec.engine === "firefox") {
      const rows = db
        .prepare("SELECT url, title, visit_count, last_visit_date FROM moz_places WHERE visit_count > 0 ORDER BY last_visit_date DESC LIMIT ?")
        .all(MAX_HISTORY_ENTRIES) as Array<{ url?: unknown; title?: unknown; visit_count?: unknown; last_visit_date?: unknown }>;
      for (const row of rows) {
        const url = typeof row.url === "string" ? row.url : "";
        if (!isSafeHttpUrl(url)) {
          skippedCount++;
          continue;
        }
        incoming.push({
          url,
          title: typeof row.title === "string" ? row.title : "",
          visitCount: Math.max(1, Number(row.visit_count ?? 1)),
          lastVisitTime: Math.floor(Number(row.last_visit_date ?? 0) / 1000),
        });
      }
    } else {
      const rows = db
        .prepare("SELECT url, title, visit_count, last_visit_time FROM urls ORDER BY last_visit_time DESC LIMIT ?")
        .all(MAX_HISTORY_ENTRIES) as Array<{ url?: unknown; title?: unknown; visit_count?: unknown; last_visit_time?: unknown }>;
      for (const row of rows) {
        const url = typeof row.url === "string" ? row.url : "";
        if (!isSafeHttpUrl(url)) {
          skippedCount++;
          continue;
        }
        incoming.push({
          url,
          title: typeof row.title === "string" ? row.title : "",
          visitCount: Math.max(1, Number(row.visit_count ?? 1)),
          lastVisitTime: webKitMicrosToUnixMs(row.last_visit_time as number | bigint | undefined),
        });
      }
    }
  });

  const storePath = path.join(target.accountRoot, "imported-history.json");
  const merged = new Map<string, ImportedBrowserHistoryEntry>();
  if (existsSync(storePath)) {
    try {
      const existing = JSON.parse(await readFile(storePath, "utf8")) as { entries?: ImportedBrowserHistoryEntry[] };
      for (const entry of existing.entries ?? []) {
        if (entry && typeof entry.url === "string") merged.set(entry.url, entry);
      }
    } catch {
      // Replace corrupted store with fresh import.
    }
  }

  for (const entry of incoming) {
    const prev = merged.get(entry.url);
    if (!prev) {
      merged.set(entry.url, entry);
    } else {
      merged.set(entry.url, {
        url: entry.url,
        title: entry.title || prev.title,
        visitCount: Math.max(prev.visitCount, entry.visitCount),
        lastVisitTime: Math.max(prev.lastVisitTime, entry.lastVisitTime),
      });
    }
  }

  const sorted = [...merged.values()]
    .sort((a, b) => b.lastVisitTime - a.lastVisitTime)
    .slice(0, MAX_HISTORY_ENTRIES);

  await writePrivateAtomic(
    storePath,
    JSON.stringify({ version: 1, updatedAt: new Date().toISOString(), entries: sorted }, null, 2),
  );

  return {
    category: "history",
    status: "imported",
    importedCount: incoming.length,
    skippedCount,
    warningCode: null,
    warningMessage: null,
  };
}

export async function importPasswords(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  if (profile.spec.engine === "firefox") {
    return {
      category: "passwords",
      status: "unsupported",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "unsupported_browser",
      warningMessage: "Importing saved passwords from Firefox is not supported.",
    };
  }

  const dbPath = path.join(profile.profileDir, "Login Data");
  if (!existsSync(dbPath)) {
    return {
      category: "passwords",
      status: "skipped",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "database_unavailable",
      warningMessage: `No saved passwords database was found in ${profile.spec.displayName}.`,
    };
  }

  if (!target.safeStorage.isEncryptionAvailable()) {
    return {
      category: "passwords",
      status: "unsupported",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "safe_storage_unavailable",
      warningMessage: "System secure storage is unavailable, so saved passwords were not imported.",
    };
  }

  if (isInsecureLinuxStorageBackend(target.safeStorage, target.platform)) {
    return {
      category: "passwords",
      status: "error",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "safe_storage_unavailable",
      warningMessage: "Linux secure keyring is unavailable; refusing to store saved passwords with basic text encryption.",
    };
  }

  const decryptor = createChromiumDecryptor(
    profile.spec,
    profile.userDataDir,
    target.platform,
    target.secretProvider,
  );

  interface RawLoginRow {
    origin_url: string;
    action_url: string;
    username_value: string;
    password_value: Uint8Array | null;
    date_created: number | bigint;
  }

  const rows = await withSqliteSnapshot(dbPath, (db) =>
    db
      .prepare("SELECT origin_url, action_url, username_value, password_value, date_created FROM logins")
      .all() as unknown as RawLoginRow[],
  );

  const incoming: ImportedPasswordEntry[] = [];
  let skippedCount = 0;
  let warningCode: BrowserImportIssueCode | null = null;
  let warningMessage: string | null = null;

  for (let idx = 0; idx < rows.length; idx++) {
    if (idx > 0 && idx % EVENT_LOOP_YIELD_BATCH === 0) await yieldEventLoop();
    const row = rows[idx];
    const originUrl = typeof row.origin_url === "string" ? row.origin_url : "";
    const username = typeof row.username_value === "string" ? row.username_value : "";
    if (!originUrl || !row.password_value || row.password_value.byteLength === 0) {
      skippedCount++;
      continue;
    }

    try {
      const password = await decryptor.decrypt(row.password_value);
      if (!password) {
        skippedCount++;
        continue;
      }
      incoming.push({
        originUrl,
        actionUrl: typeof row.action_url === "string" ? row.action_url : "",
        username,
        password,
        dateCreated: webKitMicrosToUnixMs(row.date_created),
      });
    } catch (error) {
      skippedCount++;
      if (error instanceof BrowserDecryptError) {
        warningCode ??= error.code;
        warningMessage ??= error.message;
      } else {
        warningCode ??= "decryption_unavailable";
        warningMessage ??= `Some saved passwords from ${profile.spec.displayName} could not be decrypted.`;
      }
    }
  }

  const vaultPath = path.join(target.accountRoot, "imported-passwords.vault");
  const merged = new Map<string, ImportedPasswordEntry>();
  if (existsSync(vaultPath)) {
    try {
      const decrypted = target.safeStorage.decryptString(await readFile(vaultPath));
      const existing = JSON.parse(decrypted) as { entries?: ImportedPasswordEntry[] };
      if (!existing || !Array.isArray(existing.entries)) {
        throw new Error("Invalid password vault format.");
      }
      for (const entry of existing.entries) {
        if (entry?.originUrl) merged.set(`${entry.originUrl}\0${entry.username}`, entry);
      }
    } catch {
      return {
        category: "passwords",
        status: "error",
        importedCount: 0,
        skippedCount: rows.length,
        warningCode: "safe_storage_unavailable",
        warningMessage: "Existing saved passwords vault could not be decrypted; import aborted to avoid overwriting saved entries.",
      };
    }
  }

  for (const entry of incoming) {
    merged.set(`${entry.originUrl}\0${entry.username}`, entry);
  }

  if (incoming.length > 0) {
    const payload = JSON.stringify({
      version: 1,
      updatedAt: new Date().toISOString(),
      entries: [...merged.values()],
    });
    await writePrivateAtomic(vaultPath, target.safeStorage.encryptString(payload));
  }

  return {
    category: "passwords",
    status: incoming.length > 0 || rows.length === 0 ? "imported" : "error",
    importedCount: incoming.length,
    skippedCount,
    warningCode,
    warningMessage,
  };
}
