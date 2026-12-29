import { describe, expect, it } from "vitest";
import {
  formatBrowserAddressForDisplay,
  isLocalDevelopmentUrl,
  shouldOpenInSystemBrowser,
} from "./browser-preferences";

describe("browser-preferences", () => {
  it("classifies local development URLs", () => {
    expect(isLocalDevelopmentUrl("http://localhost:3000/app")).toBe(true);
    expect(isLocalDevelopmentUrl("http://127.0.0.1:8080/")).toBe(true);
    expect(isLocalDevelopmentUrl("http://[::1]:5173/")).toBe(true);
    expect(isLocalDevelopmentUrl("http://api.localhost:4000/v1")).toBe(true);
    expect(isLocalDevelopmentUrl("https://example.com/docs")).toBe(false);
  });

  it("routes web and local URLs according to configured destinations", () => {
    const prefs = {
      link_open_destination: "system_browser" as const,
      local_url_open_destination: "in_app" as const,
      show_full_url: false,
    };
    expect(shouldOpenInSystemBrowser("https://example.com/docs", prefs)).toBe(true);
    expect(shouldOpenInSystemBrowser("http://localhost:3000/preview", prefs)).toBe(false);

    const swapped = {
      link_open_destination: "in_app" as const,
      local_url_open_destination: "system_browser" as const,
      show_full_url: true,
    };
    expect(shouldOpenInSystemBrowser("https://example.com/docs", swapped)).toBe(false);
    expect(shouldOpenInSystemBrowser("http://127.0.0.1:5173/", swapped)).toBe(true);
  });

  it("formats compact vs full URL display cleanly", () => {
    expect(formatBrowserAddressForDisplay("https://example.com/docs?tab=1#top", false)).toBe(
      "example.com/docs",
    );
    expect(formatBrowserAddressForDisplay("https://example.com/", false)).toBe("example.com");
    expect(formatBrowserAddressForDisplay("https://example.com/docs?tab=1#top", true)).toBe(
      "https://example.com/docs?tab=1#top",
    );
    expect(formatBrowserAddressForDisplay("about:blank", false)).toBe("");
  });
});
