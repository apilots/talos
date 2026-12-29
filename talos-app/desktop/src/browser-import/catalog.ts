import path from "node:path";
import type { BrowserImportFamily } from "@talos/sdk-app-server/desktop";

type BrowserEngine = "chromium" | "firefox";

export interface BrowserCatalogEntry {
  family: BrowserImportFamily;
  engine: BrowserEngine;
  displayName: string;
  keychainService?: string;
  linuxSecretApp?: string;
  userDataDirs(env: NodeJS.ProcessEnv, home: string, platform: NodeJS.Platform): string[];
  processTokens(platform: NodeJS.Platform): readonly string[];
}

function macAppSupport(home: string, ...segments: string[]): string {
  return path.join(home, "Library", "Application Support", ...segments);
}

function linuxConfig(env: NodeJS.ProcessEnv, home: string, ...segments: string[]): string {
  const base = env.XDG_CONFIG_HOME?.trim() || path.join(home, ".config");
  return path.join(base, ...segments);
}

function winLocalAppData(env: NodeJS.ProcessEnv, home: string, ...segments: string[]): string {
  const base = env.LOCALAPPDATA?.trim() || path.join(home, "AppData", "Local");
  return path.join(base, ...segments);
}

function winRoamingAppData(env: NodeJS.ProcessEnv, home: string, ...segments: string[]): string {
  const base = env.APPDATA?.trim() || path.join(home, "AppData", "Roaming");
  return path.join(base, ...segments);
}

export const BROWSER_CATALOG: readonly BrowserCatalogEntry[] = [
  {
    family: "chrome",
    engine: "chromium",
    displayName: "Google Chrome",
    keychainService: "Chrome Safe Storage",
    linuxSecretApp: "chrome",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Google", "Chrome")];
      if (platform === "win32") return [winLocalAppData(env, home, "Google", "Chrome", "User Data")];
      return [linuxConfig(env, home, "google-chrome")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["google chrome", "google chrome.app"]
        : platform === "win32"
          ? ["chrome.exe"]
          : ["google-chrome", "chrome"],
  },
  {
    family: "chrome-beta",
    engine: "chromium",
    displayName: "Google Chrome Beta",
    keychainService: "Chrome Safe Storage",
    linuxSecretApp: "chrome",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Google", "Chrome Beta")];
      if (platform === "win32") return [winLocalAppData(env, home, "Google", "Chrome Beta", "User Data")];
      return [linuxConfig(env, home, "google-chrome-beta")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["google chrome beta", "google chrome beta.app"]
        : platform === "win32"
          ? ["chrome.exe"]
          : ["google-chrome-beta"],
  },
  {
    family: "chrome-canary",
    engine: "chromium",
    displayName: "Google Chrome Canary",
    keychainService: "Chrome Canary Safe Storage",
    linuxSecretApp: "chrome",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Google", "Chrome Canary")];
      if (platform === "win32") return [winLocalAppData(env, home, "Google", "Chrome SxS", "User Data")];
      return [linuxConfig(env, home, "google-chrome-unstable")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["google chrome canary", "google chrome canary.app"]
        : platform === "win32"
          ? ["chrome.exe"]
          : ["google-chrome-unstable"],
  },
  {
    family: "edge",
    engine: "chromium",
    displayName: "Microsoft Edge",
    keychainService: "Microsoft Edge Safe Storage",
    linuxSecretApp: "edge",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Microsoft Edge")];
      if (platform === "win32") return [winLocalAppData(env, home, "Microsoft", "Edge", "User Data")];
      return [linuxConfig(env, home, "microsoft-edge")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["microsoft edge", "microsoft edge.app"]
        : platform === "win32"
          ? ["msedge.exe"]
          : ["microsoft-edge", "msedge"],
  },
  {
    family: "arc",
    engine: "chromium",
    displayName: "Arc",
    keychainService: "Arc Safe Storage",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Arc", "User Data")];
      if (platform === "win32") {
        return [winLocalAppData(env, home, "Packages", "TheBrowserCompany.Arc_ttt1ap7aakyb4", "LocalCache", "Local", "Arc", "User Data")];
      }
      return [];
    },
    processTokens: (platform) =>
      platform === "darwin" ? ["arc", "arc.app"] : platform === "win32" ? ["arc.exe"] : [],
  },
  {
    family: "brave",
    engine: "chromium",
    displayName: "Brave",
    keychainService: "Brave Safe Storage",
    linuxSecretApp: "brave",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "BraveSoftware", "Brave-Browser")];
      if (platform === "win32") return [winLocalAppData(env, home, "BraveSoftware", "Brave-Browser", "User Data")];
      return [linuxConfig(env, home, "BraveSoftware", "Brave-Browser")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["brave browser", "brave browser.app"]
        : platform === "win32"
          ? ["brave.exe"]
          : ["brave-browser", "brave"],
  },
  {
    family: "vivaldi",
    engine: "chromium",
    displayName: "Vivaldi",
    keychainService: "Vivaldi Safe Storage",
    linuxSecretApp: "vivaldi",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Vivaldi")];
      if (platform === "win32") return [winLocalAppData(env, home, "Vivaldi", "User Data")];
      return [linuxConfig(env, home, "vivaldi")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["vivaldi", "vivaldi.app"]
        : platform === "win32"
          ? ["vivaldi.exe"]
          : ["vivaldi-bin", "vivaldi"],
  },
  {
    family: "opera",
    engine: "chromium",
    displayName: "Opera",
    keychainService: "Opera Safe Storage",
    linuxSecretApp: "opera",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "com.operasoftware.Opera")];
      if (platform === "win32") return [winRoamingAppData(env, home, "Opera Software", "Opera Stable")];
      return [linuxConfig(env, home, "opera")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["opera", "opera.app"]
        : platform === "win32"
          ? ["opera.exe"]
          : ["opera"],
  },
  {
    family: "chromium",
    engine: "chromium",
    displayName: "Chromium",
    keychainService: "Chromium Safe Storage",
    linuxSecretApp: "chromium",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Chromium")];
      if (platform === "win32") return [winLocalAppData(env, home, "Chromium", "User Data")];
      return [linuxConfig(env, home, "chromium")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["chromium", "chromium.app"]
        : platform === "win32"
          ? ["chromium.exe"]
          : ["chromium", "chromium-browser"],
  },
  {
    family: "firefox",
    engine: "firefox",
    displayName: "Firefox",
    userDataDirs: (env, home, platform) => {
      if (platform === "darwin") return [macAppSupport(home, "Firefox")];
      if (platform === "win32") return [winRoamingAppData(env, home, "Mozilla", "Firefox")];
      return [path.join(home, ".mozilla", "firefox")];
    },
    processTokens: (platform) =>
      platform === "darwin"
        ? ["firefox", "firefox.app"]
        : platform === "win32"
          ? ["firefox.exe"]
          : ["firefox", "firefox-bin", "firefox-esr"],
  },
];
