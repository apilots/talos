import path from "node:path";
import psList from "ps-list";
import type { BrowserCatalogEntry } from "./catalog";

export interface RunningProcessInfo {
  name: string;
  cmd?: string;
}

export type ProcessLister = () => Promise<readonly RunningProcessInfo[]>;

export const defaultProcessLister: ProcessLister = async () => {
  const entries = await psList();
  return entries.map((entry) => ({ name: entry.name, cmd: entry.cmd }));
};

function normalizeExecutableBase(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const normalized = trimmed.replaceAll("\\", "/");
  return path.posix.basename(normalized).toLowerCase();
}

function isMacExecutableBoundary(rest: string): boolean {
  if (rest === "" || rest.startsWith("/") || rest.startsWith(" -")) {
    return true;
  }
  if (rest.startsWith(" helper")) {
    const afterHelper = rest.slice(" helper".length);
    return (
      afterHelper === "" ||
      afterHelper.startsWith("/") ||
      afterHelper.startsWith(" -") ||
      afterHelper.startsWith(" (")
    );
  }
  return false;
}

function hasMacExecutableMatch(cmdLower: string, token: string): boolean {
  const marker = `/contents/macos/${token}`;
  let index = cmdLower.indexOf(marker);
  while (index !== -1) {
    const rest = cmdLower.slice(index + marker.length);
    if (isMacExecutableBoundary(rest)) {
      return true;
    }
    index = cmdLower.indexOf(marker, index + marker.length);
  }
  return false;
}

function matchesToken(proc: RunningProcessInfo, token: string, platform: NodeJS.Platform): boolean {
  const normalizedName = normalizeExecutableBase(proc.name);
  const cmdLower = (proc.cmd ?? "").replaceAll("\\", "/").toLowerCase();

  if (token.endsWith(".app")) {
    return cmdLower.includes(`/${token}/`);
  }

  if (normalizedName === token) {
    return true;
  }

  if (platform === "darwin") {
    if (normalizedName === `${token} helper` || normalizedName.startsWith(`${token} helper (`)) {
      return true;
    }
    if (hasMacExecutableMatch(cmdLower, token)) {
      return true;
    }
  }

  if (platform === "linux") {
    const firstArg = cmdLower.split(/\s+/)[0] ?? "";
    if (normalizeExecutableBase(firstArg) === token) {
      return true;
    }
  }

  return false;
}

export function isBrowserRunning(
  spec: BrowserCatalogEntry,
  processes: readonly RunningProcessInfo[],
  platform: NodeJS.Platform = process.platform,
): boolean {
  const tokens = spec.processTokens(platform);
  if (tokens.length === 0) return false;
  return processes.some((proc) => tokens.some((token) => matchesToken(proc, token, platform)));
}
