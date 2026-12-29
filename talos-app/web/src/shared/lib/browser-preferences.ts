import type { BrowserPreferencesConfig } from "@talos/sdk-browser";
import { useSyncExternalStore } from "react";

const DEFAULT_BROWSER_PREFERENCES: BrowserPreferencesConfig = {
  link_open_destination: "in_app",
  local_url_open_destination: "in_app",
  show_full_url: false,
};

let currentPreferences: BrowserPreferencesConfig = DEFAULT_BROWSER_PREFERENCES;
const listeners = new Set<() => void>();

export function getDesktopBrowserPreferences(): BrowserPreferencesConfig {
  return currentPreferences;
}

export function setDesktopBrowserPreferences(next: BrowserPreferencesConfig): void {
  if (
    currentPreferences.link_open_destination === next.link_open_destination
    && currentPreferences.local_url_open_destination === next.local_url_open_destination
    && currentPreferences.show_full_url === next.show_full_url
  ) {
    return;
  }
  currentPreferences = next;
  for (const listener of listeners) listener();
}

export function resetDesktopBrowserPreferences(): void {
  setDesktopBrowserPreferences(DEFAULT_BROWSER_PREFERENCES);
}

export function useDesktopBrowserPreferences(): BrowserPreferencesConfig {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => currentPreferences,
    () => DEFAULT_BROWSER_PREFERENCES,
  );
}

export function isLocalDevelopmentUrl(value: string): boolean {
  try {
    const hostname = new URL(value).hostname.toLowerCase();
    return (
      hostname === "localhost"
      || hostname === "127.0.0.1"
      || hostname === "::1"
      || hostname === "[::1]"
      || hostname === "0.0.0.0"
      || hostname.endsWith(".localhost")
    );
  } catch {
    return false;
  }
}

export function shouldOpenInSystemBrowser(
  url: string,
  preferences: BrowserPreferencesConfig,
): boolean {
  const destination = isLocalDevelopmentUrl(url)
    ? preferences.local_url_open_destination
    : preferences.link_open_destination;
  return destination === "system_browser";
}

export function formatBrowserAddressForDisplay(url: string, showFullUrl: boolean): string {
  if (!url || url === "about:blank" || showFullUrl) {
    return url === "about:blank" ? "" : url;
  }
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return url;
    const path = parsed.pathname === "/" ? "" : parsed.pathname;
    return `${parsed.host}${path}`;
  } catch {
    return url;
  }
}
