import type { AppProtocol } from "@talos/sdk-core";

export type BrowserImportFamily =
  | "chrome"
  | "chrome-beta"
  | "chrome-canary"
  | "edge"
  | "arc"
  | "brave"
  | "vivaldi"
  | "opera"
  | "chromium"
  | "firefox";

export type BrowserImportCategory = "passwords" | "cookies" | "history" | "extensions";

export interface BrowserImportSource {
  /** Opaque desktop-issued identifier; never a filesystem path. */
  profileId: string;
  browserFamily: BrowserImportFamily;
  browserName: string;
  profileName: string;
  isRunning: boolean;
  available: Record<BrowserImportCategory, boolean>;
}

export interface BrowserImportSourcesResult {
  sources: BrowserImportSource[];
}

export interface BrowserImportSelection {
  passwords: boolean;
  cookies: boolean;
  history: boolean;
  extensions: boolean;
}

export interface BrowserImportListRequest {
  actorCredentials: AppProtocol.ActorCredentials | null;
}

export interface BrowserImportRequest {
  profileId: string;
  selection: BrowserImportSelection;
  actorCredentials: AppProtocol.ActorCredentials | null;
}

export type BrowserImportItemStatus = "imported" | "skipped" | "unsupported" | "error";

export type BrowserImportIssueCode =
  | "browser_running"
  | "profile_not_found"
  | "decryption_unavailable"
  | "app_bound_encryption"
  | "safe_storage_unavailable"
  | "unsupported_browser"
  | "database_unavailable"
  | "partial_failure";

export interface BrowserImportItemResult {
  category: BrowserImportCategory;
  status: BrowserImportItemStatus;
  importedCount: number;
  skippedCount: number;
  warningCode?: BrowserImportIssueCode | null;
  warningMessage?: string | null;
}

export interface BrowserImportResult {
  profileId: string;
  browserName: string;
  profileName: string;
  items: Record<BrowserImportCategory, BrowserImportItemResult>;
}

export interface ImportedBrowserHistoryEntry {
  url: string;
  title: string;
  visitCount: number;
  lastVisitTime: number;
}

export interface ImportedBrowserHistoryQueryRequest {
  query?: string;
  limit?: number;
  actorCredentials: AppProtocol.ActorCredentials | null;
}

export interface ImportedBrowserHistoryResult {
  entries: ImportedBrowserHistoryEntry[];
}

export interface ImportedBrowserPasswordSummary {
  /** Opaque desktop-issued identifier; raw passwords never cross IPC. */
  id: string;
  originUrl: string;
  username: string;
}

export interface ImportedBrowserPasswordLookupRequest {
  origin: string;
  actorCredentials: AppProtocol.ActorCredentials | null;
}

export interface ImportedBrowserPasswordLookupResult {
  credentials: ImportedBrowserPasswordSummary[];
}

export interface ImportedBrowserPasswordFillRequest {
  tabId: string;
  credentialId: string;
  actorCredentials: AppProtocol.ActorCredentials | null;
}

export interface ImportedBrowserPasswordFillResult {
  filled: boolean;
}

export interface DesktopBrowserImportBridge {
  listBrowserImportSources(
    request: BrowserImportListRequest,
  ): Promise<AppProtocol.ApiResponse<BrowserImportSourcesResult>>;
  importBrowserData(
    request: BrowserImportRequest,
  ): Promise<AppProtocol.ApiResponse<BrowserImportResult>>;
  queryImportedBrowserHistory(
    request: ImportedBrowserHistoryQueryRequest,
  ): Promise<AppProtocol.ApiResponse<ImportedBrowserHistoryResult>>;
  lookupImportedBrowserPasswords(
    request: ImportedBrowserPasswordLookupRequest,
  ): Promise<AppProtocol.ApiResponse<ImportedBrowserPasswordLookupResult>>;
  fillImportedBrowserPassword(
    request: ImportedBrowserPasswordFillRequest,
  ): Promise<AppProtocol.ApiResponse<ImportedBrowserPasswordFillResult>>;
}
