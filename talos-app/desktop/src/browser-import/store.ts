import { existsSync } from "node:fs";
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import type { ImportedBrowserHistoryEntry } from "@talos/sdk-app-server/desktop";

export interface SafeStorageAdapter {
  isEncryptionAvailable(): boolean;
  getSelectedStorageBackend?: () => string;
  encryptString(plainText: string): Buffer;
  decryptString(encrypted: Buffer): string;
}

export interface ImportedPasswordEntry {
  originUrl: string;
  actionUrl: string;
  username: string;
  password: string;
  dateCreated: number;
}

export function isInsecureLinuxStorageBackend(
  safeStorage: SafeStorageAdapter,
  platform: NodeJS.Platform,
): boolean {
  if (platform !== "linux" || typeof safeStorage.getSelectedStorageBackend !== "function") {
    return false;
  }
  const backend = safeStorage.getSelectedStorageBackend();
  return backend === "basic_text" || backend === "unknown";
}

function isSafeStorageSecure(
  safeStorage: SafeStorageAdapter,
  platform: NodeJS.Platform,
): boolean {
  if (!safeStorage.isEncryptionAvailable()) {
    return false;
  }
  return !isInsecureLinuxStorageBackend(safeStorage, platform);
}

export async function writePrivateAtomic(filePath: string, data: string | Buffer): Promise<void> {
  const dir = path.dirname(filePath);
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const tempPath = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  try {
    await writeFile(tempPath, data, { mode: 0o600 });
    await rename(tempPath, filePath);
  } catch (error) {
    await rm(tempPath, { force: true });
    throw error;
  }
}

export async function readImportedHistory(
  accountRoot: string,
  options: { query?: string; limit?: number } = {},
): Promise<ImportedBrowserHistoryEntry[]> {
  const storePath = path.join(accountRoot, "imported-history.json");
  if (!existsSync(storePath)) return [];

  let entries: ImportedBrowserHistoryEntry[];
  try {
    const parsed = JSON.parse(await readFile(storePath, "utf8")) as {
      entries?: ImportedBrowserHistoryEntry[];
    };
    entries = Array.isArray(parsed.entries) ? parsed.entries : [];
  } catch {
    return [];
  }

  const normalizedQuery = options.query?.trim().toLowerCase() ?? "";
  const limit = Math.max(1, Math.min(200, Math.trunc(options.limit ?? 50)));

  const filtered = normalizedQuery
    ? entries.filter(
        (entry) =>
          entry.url.toLowerCase().includes(normalizedQuery) ||
          entry.title.toLowerCase().includes(normalizedQuery),
      )
    : entries;

  return filtered.slice(0, limit);
}

/**
 * Desktop-local read accessor for imported passwords, scoped to an exact
 * http(s) origin. Never expose this helper to agent tools or untrusted frames.
 */
export async function lookupImportedPasswords(
  accountRoot: string,
  origin: string,
  safeStorage: SafeStorageAdapter,
  platform: NodeJS.Platform = process.platform,
): Promise<ImportedPasswordEntry[]> {
  let targetOrigin: string;
  try {
    const parsed = new URL(origin);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return [];
    targetOrigin = parsed.origin;
  } catch {
    return [];
  }

  if (!isSafeStorageSecure(safeStorage, platform)) {
    return [];
  }

  const vaultPath = path.join(accountRoot, "imported-passwords.vault");
  if (!existsSync(vaultPath)) return [];

  try {
    const decrypted = safeStorage.decryptString(await readFile(vaultPath));
    const parsed = JSON.parse(decrypted) as { entries?: ImportedPasswordEntry[] };
    if (!Array.isArray(parsed.entries)) return [];
    return parsed.entries.filter((entry) => {
      try {
        return new URL(entry.originUrl).origin === targetOrigin;
      } catch {
        return false;
      }
    });
  } catch {
    return [];
  }
}
