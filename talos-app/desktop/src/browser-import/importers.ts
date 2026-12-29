import { existsSync } from "node:fs";
import { copyFile, lstat, mkdir, readdir, readFile, rename, rm } from "node:fs/promises";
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
const MAX_EXTENSIONS = 50;
const MAX_EXTENSION_BYTES = 50 * 1024 * 1024;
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

interface ImportedExtensionRecord {
  id: string;
  version: string;
  name: string;
  path: string;
  loaded: boolean;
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

    const name = String(row.name ?? "");
    const hostKey = String(row.host_key ?? "");
    if (!name || !hostKey) {
      skippedCount++;
      continue;
    }

    let cookieValue = typeof row.value === "string" ? row.value : "";
    if (!cookieValue && row.encrypted_value && row.encrypted_value.byteLength > 0) {
      try {
        cookieValue = decryptor.decrypt(row.encrypted_value, {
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

    const expirationDate = webKitMicrosToUnixSeconds(row.expires_utc);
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

    const name = String(row.name ?? "");
    const host = String(row.host ?? "");
    const secure = Boolean(row.isSecure);
    const cookiePath = typeof row.path === "string" && row.path ? row.path : "/";
    const url = cookieUrl(host, secure, cookiePath);
    if (!name || !url) {
      skippedCount++;
      continue;
    }

    const expiry = Number(row.expiry ?? 0);
    const details: CookiesSetDetails = {
      url,
      name,
      value: String(row.value ?? ""),
      path: cookiePath,
      secure,
      httpOnly: Boolean(row.isHttpOnly),
      sameSite: mapSameSite(row.sameSite),
      ...(host.startsWith(".") ? { domain: host } : {}),
      ...(Number.isFinite(expiry) && expiry > 0 ? { expirationDate: expiry } : {}),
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
      const password = decryptor.decrypt(row.password_value);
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

async function readEnabledChromiumExtensionIds(profileDir: string): Promise<Set<string>> {
  const settings = new Map<string, { state?: unknown; disable_reasons?: unknown }>();
  for (const fileName of ["Preferences", "Secure Preferences"]) {
    const prefPath = path.join(profileDir, fileName);
    if (!existsSync(prefPath)) continue;
    try {
      const stat = await lstat(prefPath);
      if (!stat.isFile()) continue;
      const parsed = JSON.parse(await readFile(prefPath, "utf8")) as {
        extensions?: { settings?: Record<string, { state?: unknown; disable_reasons?: unknown }> };
      };
      const map = parsed.extensions?.settings;
      if (!map || typeof map !== "object") continue;
      for (const [id, entry] of Object.entries(map)) {
        if (entry && typeof entry === "object") {
          settings.set(id, entry);
        }
      }
    } catch {
      // Ignore unreadable preference file.
    }
  }

  const enabled = new Set<string>();
  for (const [id, entry] of settings) {
    const isEnabledState = entry.state === 1;
    const reasons = entry.disable_reasons;
    const noDisableReasons =
      reasons === undefined ||
      reasons === null ||
      reasons === 0 ||
      (Array.isArray(reasons) && reasons.length === 0);
    if (isEnabledState && noDisableReasons) {
      enabled.add(id);
    }
  }
  return enabled;
}

async function resolveExtensionName(
  extensionDir: string,
  manifest: { name?: unknown; default_locale?: unknown },
): Promise<string> {
  const rawName = typeof manifest.name === "string" ? manifest.name.trim() : "";
  const match = rawName.match(/^__MSG_([A-Za-z0-9_@]+)__$/);
  if (!match) return rawName || path.basename(path.dirname(extensionDir));
  const locale = typeof manifest.default_locale === "string" && /^[A-Za-z0-9_-]+$/.test(manifest.default_locale)
    ? manifest.default_locale
    : "en";
  const messagesPath = path.join(extensionDir, "_locales", locale, "messages.json");
  if (!existsSync(messagesPath)) return rawName;
  try {
    const messages = JSON.parse(await readFile(messagesPath, "utf8")) as Record<string, { message?: unknown }>;
    const key = match[1];
    const entry = messages[key] ?? Object.entries(messages).find(([k]) => k.toLowerCase() === key.toLowerCase())?.[1];
    if (typeof entry?.message === "string" && entry.message.trim()) return entry.message.trim();
  } catch {
    // Fall back to manifest name.
  }
  return rawName;
}

async function copyDirectorySafely(
  sourceDir: string,
  destDir: string,
  budget: { remaining: number; copiedFiles: number },
): Promise<void> {
  await mkdir(destDir, { recursive: true, mode: 0o700 });
  const entries = await readdir(sourceDir, { withFileTypes: true });
  for (const entry of entries) {
    const srcPath = path.join(sourceDir, entry.name);
    const stat = await lstat(srcPath);
    if (stat.isSymbolicLink()) continue;
    const dstPath = path.join(destDir, entry.name);
    if (stat.isDirectory()) {
      await copyDirectorySafely(srcPath, dstPath, budget);
    } else if (stat.isFile()) {
      budget.remaining -= stat.size;
      if (budget.remaining < 0) {
        throw new Error("Extension size exceeds the safety limit.");
      }
      await copyFile(srcPath, dstPath);
      budget.copiedFiles++;
      if (budget.copiedFiles % 50 === 0) await yieldEventLoop();
    }
  }
}

export async function importExtensions(
  profile: DiscoveredBrowserProfile,
  target: ImportTargetContext,
): Promise<BrowserImportItemResult> {
  if (profile.spec.engine === "firefox") {
    return {
      category: "extensions",
      status: "unsupported",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "unsupported_browser",
      warningMessage: "Firefox extensions are not compatible with the built-in Chromium browser.",
    };
  }

  const extensionsRoot = path.join(profile.profileDir, "Extensions");
  if (!existsSync(extensionsRoot) || !(await lstat(extensionsRoot)).isDirectory()) {
    return {
      category: "extensions",
      status: "skipped",
      importedCount: 0,
      skippedCount: 0,
      warningCode: "database_unavailable",
      warningMessage: `No extensions were found in ${profile.spec.displayName}.`,
    };
  }

  const enabledIds = await readEnabledChromiumExtensionIds(profile.profileDir);
  const destRoot = path.join(target.accountRoot, "extensions");
  await mkdir(destRoot, { recursive: true, mode: 0o700 });

  const indexPath = path.join(target.accountRoot, "imported-extensions.json");
  const existingMap = new Map<string, ImportedExtensionRecord>();
  if (existsSync(indexPath)) {
    try {
      const existing = JSON.parse(await readFile(indexPath, "utf8")) as { extensions?: ImportedExtensionRecord[] };
      for (const ext of existing.extensions ?? []) {
        if (ext?.id) existingMap.set(ext.id, ext);
      }
    } catch {
      // Replace unreadable index.
    }
  }

  let importedCount = 0;
  let skippedCount = 0;
  let warningCode: BrowserImportIssueCode | null = null;
  let warningMessage: string | null = null;

  const extDirs = (await readdir(extensionsRoot, { withFileTypes: true }))
    .filter((entry) => entry.isDirectory() && /^[a-z0-9_-]{4,64}$/i.test(entry.name))
    .slice(0, MAX_EXTENSIONS);

  for (const extEntry of extDirs) {
    const extId = extEntry.name;
    // Only auto-load extensions explicitly enabled in source Preferences / Secure Preferences.
    if (!enabledIds.has(extId)) {
      skippedCount++;
      continue;
    }

    const extPath = path.join(extensionsRoot, extId);
    let versions: string[];
    try {
      versions = (await readdir(extPath, { withFileTypes: true }))
        .filter((v) => v.isDirectory() && /^[A-Za-z0-9._-]+$/.test(v.name))
        .map((v) => v.name)
        .sort((a, b) => b.localeCompare(a, undefined, { numeric: true }));
    } catch {
      skippedCount++;
      continue;
    }

    const latestVersion = versions[0];
    if (!latestVersion) {
      skippedCount++;
      continue;
    }

    const versionDir = path.join(extPath, latestVersion);
    const manifestPath = path.join(versionDir, "manifest.json");
    if (!existsSync(manifestPath) || !(await lstat(manifestPath)).isFile()) {
      skippedCount++;
      continue;
    }

    let manifest: { name?: unknown; version?: unknown; default_locale?: unknown };
    try {
      manifest = JSON.parse(await readFile(manifestPath, "utf8")) as {
        name?: unknown;
        version?: unknown;
        default_locale?: unknown;
      };
    } catch {
      skippedCount++;
      continue;
    }

    const extDestRoot = path.join(destRoot, extId);
    const targetDir = path.join(extDestRoot, latestVersion);
    const stamp = `${process.pid}-${Date.now()}`;
    const stagingRoot = path.join(destRoot, `.staging-${extId}-${stamp}`);
    const stagingVersionDir = path.join(stagingRoot, latestVersion);
    const backupRoot = path.join(destRoot, `.backup-${extId}-${stamp}`);
    const hadPrevious = existsSync(extDestRoot);

    try {
      await copyDirectorySafely(versionDir, stagingVersionDir, {
        remaining: MAX_EXTENSION_BYTES,
        copiedFiles: 0,
      });
    } catch {
      await rm(stagingRoot, { recursive: true, force: true });
      skippedCount++;
      warningCode ??= "partial_failure";
      warningMessage ??= "Some extensions could not be copied.";
      continue;
    }

    // Transactional swap: preserve existing working extension until replacement loads cleanly.
    let swapped = false;
    try {
      if (hadPrevious) {
        await rename(extDestRoot, backupRoot);
      }
      await rename(stagingRoot, extDestRoot);
      swapped = true;

      if (target.session.extensions?.loadExtension) {
        await target.session.extensions.loadExtension(targetDir, { allowFileAccess: false });
      }
      if (hadPrevious) {
        await rm(backupRoot, { recursive: true, force: true });
      }
    } catch {
      if (swapped) {
        await rm(extDestRoot, { recursive: true, force: true });
      }
      await rm(stagingRoot, { recursive: true, force: true });
      if (hadPrevious && existsSync(backupRoot)) {
        await rename(backupRoot, extDestRoot);
      } else if (!hadPrevious) {
        existingMap.delete(extId);
      }
      skippedCount++;
      warningCode ??= "partial_failure";
      warningMessage ??= "Some Chrome extensions use APIs unsupported by the built-in browser.";
      continue;
    }

    existingMap.set(extId, {
      id: extId,
      version: typeof manifest.version === "string" ? manifest.version : latestVersion,
      name: await resolveExtensionName(versionDir, manifest),
      path: targetDir,
      loaded: true,
    });
    importedCount++;
  }

  if (importedCount > 0 || existingMap.size > 0 || existsSync(indexPath)) {
    await writePrivateAtomic(
      indexPath,
      JSON.stringify({ version: 1, updatedAt: new Date().toISOString(), extensions: [...existingMap.values()] }, null, 2),
    );
  }

  return {
    category: "extensions",
    status: importedCount > 0 || extDirs.length === 0 ? "imported" : "error",
    importedCount,
    skippedCount,
    warningCode,
    warningMessage,
  };
}

/** Reload persisted unpacked extensions into an account's Electron session on boot. */
export async function loadPersistedBrowserExtensions(
  accountRoot: string,
  browserSession: Pick<Session, "extensions">,
): Promise<void> {
  const indexPath = path.join(accountRoot, "imported-extensions.json");
  if (!existsSync(indexPath)) return;
  let records: ImportedExtensionRecord[];
  try {
    const parsed = JSON.parse(await readFile(indexPath, "utf8")) as { extensions?: ImportedExtensionRecord[] };
    records = parsed.extensions ?? [];
  } catch {
    return;
  }
  const extensionsRoot = path.resolve(accountRoot, "extensions");
  for (const record of records) {
    if (!record?.loaded || !record.path || typeof record.path !== "string") continue;
    const resolved = path.resolve(record.path);
    const rel = path.relative(extensionsRoot, resolved);
    if (rel.startsWith("..") || path.isAbsolute(rel) || !existsSync(path.join(resolved, "manifest.json"))) {
      continue;
    }
    try {
      await browserSession.extensions.loadExtension(resolved, { allowFileAccess: false });
    } catch {
      // Incompatible extensions should never block browser session startup.
    }
  }
}
