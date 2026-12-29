import { existsSync } from "node:fs";
import { copyFile, lstat, mkdir, readdir, readFile, rename, rm } from "node:fs/promises";
import path from "node:path";
import type { Session } from "electron";
import type { BrowserImportIssueCode, BrowserImportItemResult } from "@talos/sdk-app-server/desktop";
import type { DiscoveredBrowserProfile } from "./discovery";
import type { ImportTargetContext } from "./importers";
import { writePrivateAtomic } from "./store";

const MAX_EXTENSIONS = 50;
const MAX_EXTENSION_BYTES = 50 * 1024 * 1024;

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

function extractEnabledExtensionVersion(
  extId: string,
  rawPath: unknown,
  extensionsRoot: string,
): string | null {
  if (typeof rawPath !== "string" || !rawPath.trim()) return null;
  const normalized = rawPath.trim().replaceAll("\\", "/").replace(/\/+$/, "");

  // Standard Chromium relative format: "<extId>/<version>"
  const relSegments = normalized.split("/");
  if (
    relSegments.length === 2 &&
    relSegments[0] === extId &&
    /^[A-Za-z0-9._-]+$/.test(relSegments[1])
  ) {
    return relSegments[1];
  }

  // Absolute path format inside "<profileDir>/Extensions/<extId>/<version>"
  if (path.isAbsolute(rawPath)) {
    const resolved = path.resolve(rawPath);
    const expectedParent = path.resolve(extensionsRoot, extId);
    const version = path.basename(resolved);
    if (path.dirname(resolved) === expectedParent && /^[A-Za-z0-9._-]+$/.test(version)) {
      return version;
    }
  }

  return null;
}

async function readEnabledChromiumExtensionVersions(
  profileDir: string,
  extensionsRoot: string,
): Promise<Map<string, string>> {
  const settings = new Map<string, { state?: unknown; disable_reasons?: unknown; path?: unknown }>();
  for (const fileName of ["Preferences", "Secure Preferences"]) {
    const prefPath = path.join(profileDir, fileName);
    if (!existsSync(prefPath)) continue;
    try {
      const stat = await lstat(prefPath);
      if (!stat.isFile()) continue;
      const parsed = JSON.parse(await readFile(prefPath, "utf8")) as {
        extensions?: { settings?: Record<string, { state?: unknown; disable_reasons?: unknown; path?: unknown }> };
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

  const enabledVersions = new Map<string, string>();
  for (const [id, entry] of settings) {
    const isEnabledState = entry.state === 1;
    const reasons = entry.disable_reasons;
    const noDisableReasons =
      reasons === undefined ||
      reasons === null ||
      reasons === 0 ||
      (Array.isArray(reasons) && reasons.length === 0);
    if (!isEnabledState || !noDisableReasons) continue;
    const version = extractEnabledExtensionVersion(id, entry.path, extensionsRoot);
    if (version) {
      enabledVersions.set(id, version);
    }
  }
  return enabledVersions;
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

  const enabledVersions = await readEnabledChromiumExtensionVersions(profile.profileDir, extensionsRoot);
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
    // Only auto-load the exact enabled version declared in Preferences / Secure Preferences.
    const exactVersion = enabledVersions.get(extId);
    if (!exactVersion) {
      skippedCount++;
      continue;
    }

    const versionDir = path.join(extensionsRoot, extId, exactVersion);
    const manifestPath = path.join(versionDir, "manifest.json");
    if (!existsSync(versionDir) || !existsSync(manifestPath) || !(await lstat(manifestPath)).isFile()) {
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
    const targetDir = path.join(extDestRoot, exactVersion);
    const stamp = `${process.pid}-${Date.now()}`;
    const stagingRoot = path.join(destRoot, `.staging-${extId}-${stamp}`);
    const stagingVersionDir = path.join(stagingRoot, exactVersion);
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
      version: typeof manifest.version === "string" ? manifest.version : exactVersion,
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
