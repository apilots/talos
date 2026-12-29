import { homedir } from "node:os";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { safeStorage as electronSafeStorage, session as electronSession } from "electron";
import type {
  BrowserImportCategory,
  BrowserImportItemResult,
  BrowserImportResult,
  BrowserImportSelection,
  BrowserImportSourcesResult,
  ImportedBrowserHistoryResult,
} from "@talos/sdk-app-server/desktop";
import { browserAccountPartition, browserAccountRoot } from "../browser-website";
import { defaultOsSecretProvider, type OsSecretProvider } from "./crypto";
import { BrowserProfileRegistry, type DiscoveryEnvironment } from "./discovery";
import {
  importCookies,
  importExtensions,
  importHistory,
  importPasswords,
  type BrowserSessionAdapter,
} from "./importers";
import { defaultProcessLister, isBrowserRunning, type ProcessLister } from "./process-guard";
import {
  lookupImportedPasswords,
  readImportedHistory,
  type ImportedPasswordEntry,
  type SafeStorageAdapter,
} from "./store";

export interface BrowserImportServiceDependencies {
  getDiscoveryEnvironment?: () => DiscoveryEnvironment;
  listProcesses?: ProcessLister;
  getAccountRoot?: (userId: string) => string;
  getSession?: (userId: string) => BrowserSessionAdapter;
  safeStorage?: SafeStorageAdapter;
  secretProvider?: OsSecretProvider;
}

function skippedResult(category: BrowserImportCategory): BrowserImportItemResult {
  return {
    category,
    status: "skipped",
    importedCount: 0,
    skippedCount: 0,
    warningCode: null,
    warningMessage: null,
  };
}

function categoryErrorResult(
  category: BrowserImportCategory,
  browserName: string,
): BrowserImportItemResult {
  return {
    category,
    status: "error",
    importedCount: 0,
    skippedCount: 0,
    warningCode: "database_unavailable",
    warningMessage: `Could not read ${category} data from ${browserName}.`,
  };
}

async function runCategorySafely(
  category: BrowserImportCategory,
  browserName: string,
  operation: () => BrowserImportItemResult | Promise<BrowserImportItemResult>,
): Promise<BrowserImportItemResult> {
  try {
    return await operation();
  } catch {
    return categoryErrorResult(category, browserName);
  }
}

export class BrowserImportService {
  private readonly registry = new BrowserProfileRegistry();
  private readonly getDiscoveryEnvironment: () => DiscoveryEnvironment;
  private readonly listProcesses: ProcessLister;
  private readonly getAccountRoot: (userId: string) => string;
  private readonly getSession: (userId: string) => BrowserSessionAdapter;
  private readonly getSafeStorage: () => SafeStorageAdapter;
  private readonly secretProvider: OsSecretProvider;

  constructor(deps: BrowserImportServiceDependencies = {}) {
    this.getDiscoveryEnvironment =
      deps.getDiscoveryEnvironment ??
      (() => ({
        platform: process.platform,
        home: homedir(),
        env: process.env,
      }));
    this.listProcesses = deps.listProcesses ?? defaultProcessLister;
    this.getAccountRoot = deps.getAccountRoot ?? ((userId) => browserAccountRoot(userId));
    this.getSession =
      deps.getSession ??
      ((userId) => {
        const ses = electronSession.fromPartition(browserAccountPartition(userId));
        return {
          cookies: ses.cookies,
          extensions: ses.extensions,
        };
      });
    this.getSafeStorage = deps.safeStorage ? () => deps.safeStorage! : () => electronSafeStorage;
    this.secretProvider = deps.secretProvider ?? defaultOsSecretProvider;
  }

  async listSources(): Promise<BrowserImportSourcesResult> {
    let processes: readonly { name: string; cmd?: string }[] = [];
    try {
      processes = await this.listProcesses();
    } catch {
      // Allow listing discovered profiles even if process enumeration temporarily fails.
    }
    const sources = this.registry.discover(processes, this.getDiscoveryEnvironment());
    return { sources };
  }

  async importData(
    userId: string,
    profileId: string,
    selection: BrowserImportSelection,
  ): Promise<BrowserImportResult> {
    if (!userId.trim()) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "A signed-in account is required to import browser data.",
        localization: null,
      });
    }

    if (
      !selection.passwords &&
      !selection.cookies &&
      !selection.history &&
      !selection.extensions
    ) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "Select at least one data type to import.",
        localization: null,
      });
    }

    const profile = this.registry.get(profileId);
    if (!profile) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "The selected browser profile is no longer available. Refresh and try again.",
        localization: null,
      });
    }

    const env = this.getDiscoveryEnvironment();
    let processes: readonly { name: string; cmd?: string }[];
    try {
      processes = await this.listProcesses();
    } catch {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.ServiceUnavailable,
        message: `Could not verify whether ${profile.spec.displayName} is closed. Close it and try again.`,
        localization: null,
      });
    }

    if (isBrowserRunning(profile.spec, processes, env.platform)) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.Conflict,
        message: `Close ${profile.spec.displayName} completely before importing.`,
        localization: null,
      });
    }

    const target = {
      accountRoot: this.getAccountRoot(userId),
      session: this.getSession(userId),
      safeStorage: this.getSafeStorage(),
      platform: env.platform,
      secretProvider: this.secretProvider,
    };

    const browserName = profile.spec.displayName;
    const items: Record<BrowserImportCategory, BrowserImportItemResult> = {
      passwords: selection.passwords
        ? await runCategorySafely("passwords", browserName, () => importPasswords(profile, target))
        : skippedResult("passwords"),
      cookies: selection.cookies
        ? await runCategorySafely("cookies", browserName, () => importCookies(profile, target))
        : skippedResult("cookies"),
      history: selection.history
        ? await runCategorySafely("history", browserName, () => importHistory(profile, target))
        : skippedResult("history"),
      extensions: selection.extensions
        ? await runCategorySafely("extensions", browserName, () => importExtensions(profile, target))
        : skippedResult("extensions"),
    };

    return {
      profileId: profile.profileId,
      browserName: profile.spec.displayName,
      profileName: profile.profileName,
      items,
    };
  }

  async queryHistory(
    userId: string,
    options: { query?: string; limit?: number } = {},
  ): Promise<ImportedBrowserHistoryResult> {
    if (!userId.trim()) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "A signed-in account is required.",
        localization: null,
      });
    }
    const entries = await readImportedHistory(this.getAccountRoot(userId), options);
    return { entries };
  }

  /** Desktop-local credential lookup for built-in browser autofill; never exposed to agent tools. */
  async lookupPasswords(userId: string, origin: string): Promise<ImportedPasswordEntry[]> {
    if (!userId.trim()) return [];
    const env = this.getDiscoveryEnvironment();
    return lookupImportedPasswords(this.getAccountRoot(userId), origin, this.getSafeStorage(), env.platform);
  }
}

export const desktopBrowserImportService = new BrowserImportService();
