export const DEFAULT_CONTRIBUTOR_HANDLE = "xuvyn";
const DEFAULT_OFFICIAL_URL = "https://talos.love";
const HANDLE_RE = /^[a-zA-Z0-9-]+$/;

function getOfficialBaseUrl(): string {
  const raw: unknown = import.meta.env.VITE_TALOS_OFFICIAL_URL;
  const configured = typeof raw === "string" ? raw.trim() : "";
  if (configured) {
    try {
      const parsed = new URL(configured);
      if (parsed.protocol === "https:" || parsed.protocol === "http:") {
        return configured.replace(/\/+$/, "");
      }
    } catch {
      // Ignore malformed env overrides and fall back to the canonical site.
    }
  }
  return DEFAULT_OFFICIAL_URL;
}

export function sanitizeContributorHandle(raw: string): string | null {
  const cleaned = raw.trim().replace(/^@+/, "");
  if (!cleaned || !HANDLE_RE.test(cleaned)) return null;
  return cleaned;
}

function localePrefix(locale: string): string {
  return locale === "zh-CN" ? "/zh" : "";
}

export function buildContributorsWallUrl(locale: string, baseUrl = getOfficialBaseUrl()): string {
  return `${baseUrl}${localePrefix(locale)}/contributors`;
}

export function buildContributorCardUrl(
  handle: string,
  locale: string,
  baseUrl = getOfficialBaseUrl(),
): string {
  return `${baseUrl}${localePrefix(locale)}/c/${encodeURIComponent(handle)}`;
}

export function withEmbedTheme(url: string, theme: "dark" | "light"): string {
  const parsed = new URL(url);
  parsed.searchParams.set("theme", theme);
  return parsed.toString();
}
