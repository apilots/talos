import { useEffect, useEffectEvent, useState } from "react";
import { unwrapTalosApiResponse } from "@talos/sdk-core";
import type {
  DesktopBrowserRequest,
  DesktopBrowserState,
  ImportedBrowserHistoryEntry,
  ImportedBrowserHistoryResult,
  ImportedBrowserPasswordFillResult,
  ImportedBrowserPasswordLookupResult,
  ImportedBrowserPasswordSummary,
} from "@talos/sdk-app-server/desktop";
import { createDesktopTalosClient, getDesktopBridge } from "@/shared/api/desktop-client";
import { resetDesktopBrowserPreferences, setDesktopBrowserPreferences } from "@/shared/lib/browser-preferences";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";

export async function desktopBrowserRequest(request: Exclude<DesktopBrowserRequest, { kind: "bind" | "clearBrowsingData" }>) {
  const browser = getDesktopBridge()?.browserWorkspace;
  if (!browser) throw new Error("Desktop browser is unavailable.");
  return unwrapTalosApiResponse(await browser.request(request));
}

export async function clearDesktopBrowsingData() {
  const browser = getDesktopBridge()?.browserWorkspace;
  if (!browser) throw new Error("Desktop browser is unavailable.");
  const connection = useAppStore.getState().connection;
  const token = connection.authStatus === "open" ? "" : connection.authToken;
  return unwrapTalosApiResponse(await browser.request({
    kind: "clearBrowsingData",
    actorCredentials: token ? { credential: { type: "existing_session_token", token } } : null,
  }));
}

export async function queryDesktopBrowserHistory(
  query?: string,
  limit = 8,
): Promise<ImportedBrowserHistoryEntry[]> {
  const browserImport = getDesktopBridge()?.browserImport;
  if (!browserImport) return [];
  const connection = useAppStore.getState().connection;
  const token = connection.authStatus === "open" ? "" : connection.authToken;
  const result = unwrapTalosApiResponse<ImportedBrowserHistoryResult>(
    await browserImport.queryImportedBrowserHistory({
      query,
      limit,
      actorCredentials: token ? { credential: { type: "existing_session_token", token } } : null,
    }),
  );
  return result.entries;
}

export async function lookupDesktopBrowserPasswords(
  origin: string,
): Promise<ImportedBrowserPasswordSummary[]> {
  const browserImport = getDesktopBridge()?.browserImport;
  if (!browserImport) return [];
  const connection = useAppStore.getState().connection;
  const token = connection.authStatus === "open" ? "" : connection.authToken;
  const result = unwrapTalosApiResponse<ImportedBrowserPasswordLookupResult>(
    await browserImport.lookupImportedBrowserPasswords({
      origin,
      actorCredentials: token ? { credential: { type: "existing_session_token", token } } : null,
    }),
  );
  return result.credentials;
}

export async function fillDesktopBrowserPassword(
  tabId: string,
  credentialId: string,
): Promise<boolean> {
  const browserImport = getDesktopBridge()?.browserImport;
  if (!browserImport) return false;
  const connection = useAppStore.getState().connection;
  const token = connection.authStatus === "open" ? "" : connection.authToken;
  const result = unwrapTalosApiResponse<ImportedBrowserPasswordFillResult>(
    await browserImport.fillImportedBrowserPassword({
      tabId,
      credentialId,
      actorCredentials: token ? { credential: { type: "existing_session_token", token } } : null,
    }),
  );
  return result.filled;
}

/** Both workspace Plus entries use the same runtime-specific creation path. */
export function useWorkspaceWebpageCreation() {
  const sessionId = useAppStore(state => state.desktopBrowser?.sessionId);
  const createPreview = useAppStore(state => state.createWorkspaceWebpage);
  const native = Boolean(getDesktopBridge()?.browserWorkspace);
  const [error, setError] = useState(false);
  return { disabled: native && !sessionId, error, create: () => {
    if (!native) createPreview();
    else if (sessionId) { setError(false);void desktopBrowserRequest({ kind: "new", sessionId }).catch(() => setError(true)); }
  } };
}

/** Subscribe before binding so target creation during authentication is not lost. */
export function useDesktopBrowserWorkspace(presentation?: "split" | "hint") {
  const browser = getDesktopBridge()?.browserWorkspace;
  const scope = useAppStore(state => connectionScope(state.connection));
  const ready = useAppStore(state => ["authenticated", "open"].includes(state.connection.authStatus));
  const sync = useEffectEvent((state: DesktopBrowserState) => useAppStore.getState().syncDesktopBrowser(state, presentation));
  useEffect(() => {
    if (!browser || !ready) {
      resetDesktopBrowserPreferences();
      return;
    }
    let stopped = false, sessionId: string | undefined;
    const receive = (state: DesktopBrowserState) => {
      if (stopped) return;
      sync(state);
      sessionId = useAppStore.getState().desktopBrowser?.sessionId;
    };
    const unsubscribe = browser.onState(receive);
    const connection = useAppStore.getState().connection;
    const token = connection.authStatus === "open" ? "" : connection.authToken;
    const bridge = getDesktopBridge();
    if (bridge && typeof bridge.invoke === "function") {
      void createDesktopTalosClient(bridge, () => token).config.get("browser").then(response => {
        if (!stopped && response.type === "browser") setDesktopBrowserPreferences(response.config);
      }).catch(() => {});
    }
    void browser.request({ kind: "bind", actorCredentials: token ? { credential: { type: "existing_session_token", token } } : null }).then(response => {
      const state = unwrapTalosApiResponse<DesktopBrowserState | null>(response);
      if (!state) return;
      if (stopped) void browser.request({ kind: "unbind", sessionId: state.sessionId });
      else receive(state);
    }).catch(error => { if (!stopped) console.error("Browser workspace binding failed", error); });
    return () => {
      stopped = true;unsubscribe();useAppStore.getState().syncDesktopBrowser(null);
      resetDesktopBrowserPreferences();
      if (sessionId) void browser.request({ kind: "unbind", sessionId });
    };
  }, [browser, scope, ready]);
}
