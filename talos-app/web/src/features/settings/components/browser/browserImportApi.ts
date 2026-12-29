import { unwrapTalosApiResponse, type AppProtocol } from "@talos/sdk-core";
import type {
  BrowserImportResult,
  BrowserImportSelection,
  BrowserImportSourcesResult,
  ImportedBrowserHistoryResult,
} from "@talos/sdk-app-server/desktop";

import { getDesktopBridge } from "@/shared/api/desktop-client";
import { useAppStore } from "@/shared/store/app-store";

function currentActorCredentials(): AppProtocol.ActorCredentials | null {
  const connection = useAppStore.getState().connection;
  const token = connection.authStatus === "open" ? "" : connection.authToken;
  return token ? { credential: { type: "existing_session_token", token } } : null;
}

export function isBrowserImportAvailable(): boolean {
  return Boolean(getDesktopBridge()?.browserImport);
}

export async function listBrowserImportSources(): Promise<BrowserImportSourcesResult> {
  const bridge = getDesktopBridge()?.browserImport;
  if (!bridge) {
    throw new Error("Desktop browser import is unavailable.");
  }
  return unwrapTalosApiResponse<BrowserImportSourcesResult>(
    await bridge.listBrowserImportSources({ actorCredentials: currentActorCredentials() }),
  );
}

export async function importBrowserData(
  profileId: string,
  selection: BrowserImportSelection,
): Promise<BrowserImportResult> {
  const bridge = getDesktopBridge()?.browserImport;
  if (!bridge) {
    throw new Error("Desktop browser import is unavailable.");
  }
  return unwrapTalosApiResponse<BrowserImportResult>(
    await bridge.importBrowserData({
      profileId,
      selection,
      actorCredentials: currentActorCredentials(),
    }),
  );
}

export async function queryImportedBrowserHistory(
  query?: string,
  limit?: number,
): Promise<ImportedBrowserHistoryResult> {
  const bridge = getDesktopBridge()?.browserImport;
  if (!bridge) {
    throw new Error("Desktop browser import is unavailable.");
  }
  return unwrapTalosApiResponse<ImportedBrowserHistoryResult>(
    await bridge.queryImportedBrowserHistory({
      query,
      limit,
      actorCredentials: currentActorCredentials(),
    }),
  );
}
