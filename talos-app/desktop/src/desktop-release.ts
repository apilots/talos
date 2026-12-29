import type { UpdateChannel } from "../../shared/desktop-updates";
import { createHash } from "node:crypto";
import { open, rm } from "node:fs/promises";

export const releases = "https://github.com/apilots/talos/releases";

export interface DesktopRelease {
  version: string;
  name: string;
  size: number;
  sha256: string;
}

// Talos maintenance builds follow their base release, unlike SemVer prereleases.
function versionParts(version: string) {
  const match = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([1-9]\d*)|-nightly\.([1-9]\d{7}))?$/.exec(version);
  if (!match) return null;
  const parts = match.slice(1, 4).map(Number);
  parts.push(match[5] ? -1 : Number(match[4] ?? 0), Number(match[5] ?? 0));
  return parts.every(Number.isSafeInteger) ? parts : null;
}

export function newerRelease(candidate: string, current: string): boolean {
  const next = versionParts(candidate);
  const installed = versionParts(current);
  if (!next || !installed) return false;
  const index = next.findIndex((part, i) => part !== installed[i]);
  return index >= 0 && next[index] > installed[index];
}

export function releaseTag(version: string) {
  if (!versionParts(version)) return null;
  return version.includes("-nightly.") ? version : "v" + version;
}

export function selectRelease(manifest: unknown, current: string, suffix: string, channel: UpdateChannel = "stable"): DesktopRelease | null {
  if (!manifest || typeof manifest !== "object" || !("version" in manifest) || typeof manifest.version !== "string"
    || !("tag" in manifest) || manifest.tag !== releaseTag(manifest.version)
    || manifest.version.includes("-nightly.") !== (channel === "nightly") || !newerRelease(manifest.version, current)
    || !("assets" in manifest) || !Array.isArray(manifest.assets)) return null;
  const name = "Talos-Desktop-" + manifest.version + suffix;
  const assets: unknown[] = manifest.assets;
  const matches = assets.filter((asset): asset is Record<string, unknown> =>
    !!asset && typeof asset === "object" && "name" in asset && asset.name === name);
  if (matches.length !== 1) return null;
  const { size, sha256 } = matches[0];
  if (typeof size !== "number" || !Number.isSafeInteger(size) || size < 1 || size > 1024 ** 3
    || typeof sha256 !== "string" || !/^[a-f0-9]{64}$/i.test(sha256)) return null;
  return { version: manifest.version, name, size, sha256: sha256.toLowerCase() };
}

async function* releaseBytes(url: string, limit: number, timeout: number, cancel?: AbortSignal) {
  const deadline = AbortSignal.timeout(timeout);
  const signal = cancel ? AbortSignal.any([cancel, deadline]) : deadline;
  for (let redirects = 0; redirects <= 4; redirects++) {
    const response = await fetch(url, { signal, redirect: "manual" });
    if (response.status !== 200 || !response.body) {
      await response.body?.cancel();
      const location = response.headers.get("location");
      if (!location || ![301, 302, 303, 307, 308].includes(response.status)) throw new Error("Release unavailable");
      const next = new URL(location, url);
      if (!["https://github.com", "https://release-assets.githubusercontent.com", "https://objects.githubusercontent.com"].includes(next.origin)) {
        throw new Error("Unexpected release redirect");
      }
      url = next.href;
      continue;
    }
    const reader = response.body.getReader();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) return;
        limit -= value.byteLength;
        if (limit < 0) throw new Error("Oversized release response");
        yield value;
      }
    } finally {
      await reader.cancel().catch(() => undefined);
    }
  }
  throw new Error("Too many release redirects");
}

export function isDebianInstall() {
  return process.platform === "linux" && process.execPath === "/opt/Talos/talos-desktop";
}

async function releaseJson(url: string, limit = 1024 ** 2): Promise<unknown> {
  const chunks = [];
  for await (const bytes of releaseBytes(url, limit, 15_000)) chunks.push(bytes);
  return JSON.parse(Buffer.concat(chunks).toString("utf8"));
}

async function checkNightly(current: string, suffix: string) {
  const entries = await releaseJson("https://api.github.com/repos/apilots/talos/releases?per_page=10", 5 * 1024 ** 2);
  if (!Array.isArray(entries)) throw new Error("Invalid release list");
  let best = current;
  for (const entry of entries as unknown[]) {
    if (!entry || typeof entry !== "object" || !("draft" in entry) || !("prerelease" in entry) || !("tag_name" in entry)) continue;
    if (entry.draft !== false || entry.prerelease !== true || typeof entry.tag_name !== "string") continue;
    const version = entry.tag_name;
    if (version === releaseTag(version) && newerRelease(version, best)) best = version;
  }
  if (best === current) return null;
  const manifest = await releaseJson(releases + "/download/" + releaseTag(best) + "/manifest.json");
  const release = selectRelease(manifest, current, suffix, "nightly");
  if (release?.version !== best) throw new Error("Invalid nightly manifest");
  return release;
}

export async function checkRelease(current: string, channel: UpdateChannel = "stable") {
  let suffix: string;
  if (process.platform === "darwin" && process.arch === "arm64") {
    suffix = "-macos-arm64.dmg";
  } else if (process.platform === "linux" && (process.arch === "x64" || process.arch === "arm64")) {
    const arch = process.arch === "x64" ? "amd64" : "arm64";
    suffix = `-linux-${arch}.${isDebianInstall() ? "deb" : "AppImage"}`;
  } else {
    return null;
  }
  if (!versionParts(current)) return null;
  const stable = releaseJson(releases + "/latest/download/manifest.json")
    .then(manifest => selectRelease(manifest, current, suffix));
  if (channel === "stable") return stable;
  const results = await Promise.allSettled([stable, checkNightly(current, suffix)]);
  let best: DesktopRelease | null = null;
  for (const result of results) {
    if (result.status === "fulfilled" && result.value && newerRelease(result.value.version, best?.version ?? current)) {
      best = result.value;
    }
  }
  const failure = results.find(result => result.status === "rejected");
  if (!best && failure) throw failure.reason;
  return best;
}

export async function downloadRelease(release: DesktopRelease, file: string, progress: (value: number) => void, cancel?: AbortSignal) {
  const url = releases + "/download/" + releaseTag(release.version) + "/" + release.name;
  const digest = createHash("sha256");
  const target = await open(file, "wx", 0o600);
  let received = 0;
  let percent = 0;
  try {
    for await (const bytes of releaseBytes(url, release.size, 30 * 60_000, cancel)) {
      await target.writeFile(bytes);
      digest.update(bytes);
      received += bytes.byteLength;
      const next = Math.min(99, Math.floor(received / release.size * 100));
      if (next !== percent) progress(percent = next);
    }
    if (received !== release.size || digest.digest("hex") !== release.sha256) throw new Error("Release verification failed");
    await target.sync();
    percent = 100;
    progress(100);
  } finally {
    await target.close();
    if (percent !== 100) await rm(file, { force: true });
  }
}
