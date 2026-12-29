import { createHmac, randomBytes } from "node:crypto";
import { existsSync, lstatSync, readdirSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import type { BrowserImportCategory, BrowserImportSource } from "@talos/sdk-app-server/desktop";
import { BROWSER_CATALOG, type BrowserCatalogEntry } from "./catalog";
import { isBrowserRunning, type RunningProcessInfo } from "./process-guard";

export interface DiscoveredBrowserProfile {
  profileId: string;
  spec: BrowserCatalogEntry;
  userDataDir: string;
  profileDir: string;
  profileKey: string;
  profileName: string;
  available: Record<BrowserImportCategory, boolean>;
}

export interface DiscoveryEnvironment {
  platform: NodeJS.Platform;
  home: string;
  env: NodeJS.ProcessEnv;
  catalog?: readonly BrowserCatalogEntry[];
}

function isRegularFile(filePath: string): boolean {
  try {
    return lstatSync(filePath).isFile();
  } catch {
    return false;
  }
}

function isRealDirectory(dirPath: string): boolean {
  try {
    return lstatSync(dirPath).isDirectory();
  } catch {
    return false;
  }
}

export function resolveChromiumCookiesPath(profileDir: string): string | null {
  const candidates = [
    path.join(profileDir, "Network", "Cookies"),
    path.join(profileDir, "Cookies"),
  ];
  return candidates.find(isRegularFile) ?? null;
}

function chromiumAvailability(profileDir: string): Record<BrowserImportCategory, boolean> {
  return {
    passwords: isRegularFile(path.join(profileDir, "Login Data")),
    cookies: resolveChromiumCookiesPath(profileDir) !== null,
    history: isRegularFile(path.join(profileDir, "History")),
    extensions: isRealDirectory(path.join(profileDir, "Extensions")),
  };
}

function firefoxAvailability(profileDir: string): Record<BrowserImportCategory, boolean> {
  return {
    passwords: false,
    cookies: isRegularFile(path.join(profileDir, "cookies.sqlite")),
    history: isRegularFile(path.join(profileDir, "places.sqlite")),
    extensions: false,
  };
}

function readLocalStateProfileNames(userDataDir: string): Map<string, string> {
  const names = new Map<string, string>();
  const localStatePath = path.join(userDataDir, "Local State");
  if (!isRegularFile(localStatePath)) return names;
  try {
    const parsed = JSON.parse(readFileSync(localStatePath, "utf8")) as {
      profile?: { info_cache?: Record<string, { name?: unknown; gaia_name?: unknown; user_name?: unknown }> };
    };
    const cache = parsed.profile?.info_cache;
    if (!cache || typeof cache !== "object") return names;
    for (const [dirName, meta] of Object.entries(cache)) {
      const display =
        (typeof meta?.name === "string" && meta.name.trim()) ||
        (typeof meta?.gaia_name === "string" && meta.gaia_name.trim()) ||
        (typeof meta?.user_name === "string" && meta.user_name.trim()) ||
        dirName;
      names.set(dirName, display);
    }
  } catch {
    // Ignore malformed Local State and fall back to directory scanning.
  }
  return names;
}

function hasAnyCategory(available: Record<BrowserImportCategory, boolean>): boolean {
  return available.passwords || available.cookies || available.history || available.extensions;
}

function discoverChromiumProfiles(
  spec: BrowserCatalogEntry,
  userDataDir: string,
  makeId: (key: string) => string,
): DiscoveredBrowserProfile[] {
  if (!isRealDirectory(userDataDir)) return [];
  const infoNames = readLocalStateProfileNames(userDataDir);
  const candidateKeys = new Set<string>();

  // Opera stores profile data directly in the userDataDir (no Default subdirectory).
  const directAvail = chromiumAvailability(userDataDir);
  if (spec.family === "opera" && hasAnyCategory(directAvail)) {
    return [{
      profileId: makeId(`${spec.family}:${userDataDir}:Default`),
      spec,
      userDataDir,
      profileDir: userDataDir,
      profileKey: "Default",
      profileName: "Default",
      available: directAvail,
    }];
  }

  for (const key of infoNames.keys()) {
    if (!key.includes("/") && !key.includes("\\") && key !== "." && key !== "..") {
      candidateKeys.add(key);
    }
  }

  try {
    for (const entry of readdirSync(userDataDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      if (entry.name === "Default" || /^Profile \d+$/.test(entry.name)) {
        candidateKeys.add(entry.name);
      }
    }
  } catch {
    return [];
  }

  const profiles: DiscoveredBrowserProfile[] = [];
  const sortedKeys = [...candidateKeys].sort((a, b) => {
    if (a === "Default") return -1;
    if (b === "Default") return 1;
    return a.localeCompare(b, undefined, { numeric: true });
  });

  for (const profileKey of sortedKeys) {
    const profileDir = path.join(userDataDir, profileKey);
    if (!isRealDirectory(profileDir)) continue;
    const available = chromiumAvailability(profileDir);
    if (!hasAnyCategory(available)) continue;
    profiles.push({
      profileId: makeId(`${spec.family}:${profileDir}`),
      spec,
      userDataDir,
      profileDir,
      profileKey,
      profileName: infoNames.get(profileKey) ?? profileKey,
      available,
    });
  }
  return profiles;
}

function discoverFirefoxProfiles(
  spec: BrowserCatalogEntry,
  userDataDir: string,
  makeId: (key: string) => string,
): DiscoveredBrowserProfile[] {
  const iniPath = path.join(userDataDir, "profiles.ini");
  if (!isRegularFile(iniPath)) return [];

  let content: string;
  try {
    content = readFileSync(iniPath, "utf8");
  } catch {
    return [];
  }

  const sections: Array<Record<string, string>> = [];
  let current: Record<string, string> | null = null;
  for (const rawLine of content.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#") || line.startsWith(";")) continue;
    if (line.startsWith("[") && line.endsWith("]")) {
      const sectionName = line.slice(1, -1);
      if (sectionName.startsWith("Profile")) {
        current = {};
        sections.push(current);
      } else {
        current = null;
      }
      continue;
    }
    const sep = line.indexOf("=");
    if (current && sep > 0) {
      current[line.slice(0, sep).trim()] = line.slice(sep + 1).trim();
    }
  }

  const profiles: DiscoveredBrowserProfile[] = [];
  for (const section of sections) {
    const rawPath = section.Path;
    if (!rawPath) continue;
    const isRelative = section.IsRelative !== "0";
    const profileDir = isRelative ? path.resolve(userDataDir, rawPath) : path.resolve(rawPath);
    if (isRelative) {
      const rel = path.relative(userDataDir, profileDir);
      if (rel.startsWith("..") || path.isAbsolute(rel)) continue;
    }
    if (!existsSync(profileDir) || !isRealDirectory(profileDir)) continue;
    const available = firefoxAvailability(profileDir);
    if (!hasAnyCategory(available)) continue;
    const profileName = section.Name?.trim() || path.basename(profileDir);
    profiles.push({
      profileId: makeId(`${spec.family}:${profileDir}`),
      spec,
      userDataDir,
      profileDir,
      profileKey: path.basename(profileDir),
      profileName,
      available,
    });
  }
  return profiles;
}

export class BrowserProfileRegistry {
  private readonly secret = randomBytes(32);
  private readonly profiles = new Map<string, DiscoveredBrowserProfile>();

  private makeId(canonicalKey: string): string {
    return `profile-${createHmac("sha256", this.secret).update(canonicalKey).digest("hex").slice(0, 24)}`;
  }

  discover(
    processes: readonly RunningProcessInfo[],
    environment: DiscoveryEnvironment = {
      platform: process.platform,
      home: homedir(),
      env: process.env,
    },
  ): BrowserImportSource[] {
    const catalog = environment.catalog ?? BROWSER_CATALOG;
    this.profiles.clear();
    const sources: BrowserImportSource[] = [];
    const seenDirs = new Set<string>();

    for (const spec of catalog) {
      const dirs = spec.userDataDirs(environment.env, environment.home, environment.platform);
      const running = isBrowserRunning(spec, processes, environment.platform);
      for (const userDataDir of dirs) {
        const resolved = path.resolve(userDataDir);
        if (seenDirs.has(`${spec.family}:${resolved}`)) continue;
        seenDirs.add(`${spec.family}:${resolved}`);
        const found =
          spec.engine === "chromium"
            ? discoverChromiumProfiles(spec, resolved, (key) => this.makeId(key))
            : discoverFirefoxProfiles(spec, resolved, (key) => this.makeId(key));
        for (const profile of found) {
          this.profiles.set(profile.profileId, profile);
          sources.push({
            profileId: profile.profileId,
            browserFamily: spec.family,
            browserName: spec.displayName,
            profileName: profile.profileName,
            isRunning: running,
            available: profile.available,
          });
        }
      }
    }

    return sources;
  }

  get(profileId: string): DiscoveredBrowserProfile | undefined {
    return this.profiles.get(profileId);
  }
}
