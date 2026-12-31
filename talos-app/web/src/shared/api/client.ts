import { createBrowserTalosClient, createWebCryptoComputerRoutes, deferredWebCryptoRoutes, TalosApiError, type TrustedComputerRoutes } from "@talos/sdk-browser";

import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import { connectionScope } from "@/shared/store/connection-scope";
import { bindComputerTarget, deferProductClient } from "./computer-target";
import { actorCredentialsFromToken, createDesktopTalosClient, getDesktopBridge } from "./desktop-client";
import { desktopProductOwner, withManagementTimeout, type ProductTarget } from "./desktop-owner";
import { productQueries, sessionComputer, type SessionDetail } from "./computer-queries";
import { sessionRouteComputer } from "./session-route";
import { installPreviewResources } from "./preview-resources";
import { routeDevice } from "./route-device";
import { resolveServerBaseUrl } from "./server-base-url";
import { useAppStore, getConnectionSettings } from "@/shared/store/app-store";

type BrowserTalosClient = ReturnType<typeof createBrowserTalosClient>;
type Methods<T, K extends keyof T> = Pick<T, K>;

/** Transport-neutral API surface consumed by the Web application. */
export type TalosWebClient = {
  capabilities: BrowserTalosClient["capabilities"];
  agents: Methods<BrowserTalosClient["agents"], "list" | "read" | "create" | "update" | "delete" | "handoff" | "moveTeam" | "merge" | "send">;
  agentProviders: BrowserTalosClient["agentProviders"];
  agentTeams: BrowserTalosClient["agentTeams"];
  forComputer?: (computerId: string) => TalosWebClient;
  trajectory: BrowserTalosClient["trajectory"];
  artifacts: Methods<BrowserTalosClient["artifacts"], "list">;
  swarm: BrowserTalosClient["swarm"];
  automation: BrowserTalosClient["automation"];
  builtinJobs: BrowserTalosClient["builtinJobs"];
  computers: Methods<
    BrowserTalosClient["computers"],
    "local" | "list" | "read" | "rename" | "setStatus" | "delete"
  >;
  auth: Methods<BrowserTalosClient["auth"], "logout">;
  user: Methods<BrowserTalosClient["user"], "current">;
  profile: Methods<BrowserTalosClient["profile"], "read">;
  llm: Methods<BrowserTalosClient["llm"], "get" | "update">;
  config: Methods<BrowserTalosClient["config"], "get" | "update">;
  models: Methods<BrowserTalosClient["models"], "list">;
  sessions: Methods<
    BrowserTalosClient["sessions"],
    | "list"
    | "patch"
    | "close"
    | "delete"
    | "cancel"
    | "compact"
    | "clear"
    | "fork"
    | "activity"
    | "activeTurn"
    | "sideChat"
    | "subagents"
    | "history"
    | "recoverTimeline"
  > & { get: (request: Parameters<BrowserTalosClient["sessions"]["get"]>[0]) => Promise<SessionDetail> };
  messageQueue: Methods<
    BrowserTalosClient["messageQueue"],
    "list" | "add" | "update" | "delete" | "reorder" | "start"
  >;
  projects: Methods<BrowserTalosClient["projects"], "list" | "create" | "patch" | "delete">;
  files: Methods<BrowserTalosClient["files"], "upload" | "list" | "read" | "content" | "update" | "delete" | "preview">;
  fs: Methods<
    BrowserTalosClient["fs"],
    "gitCheckout" | "gitWorktree" | "gitWorktreeInventoryList" | "gitWorktreeInventoryRemove"
  > & {
    directory: Methods<BrowserTalosClient["fs"]["directory"], "read" | "create">;
  };
  memory: Methods<BrowserTalosClient["memory"], "list" | "get" | "put" | "search" | "listEntries" | "getEntry">;
  workspaceDocs: Methods<BrowserTalosClient["workspaceDocs"], "info" | "get" | "put">;
  skills: Methods<BrowserTalosClient["skills"], "list" | "suggest" | "read">;
  desktop: Methods<BrowserTalosClient["desktop"], "open" | "connect">;
  browser: Methods<BrowserTalosClient["browser"], "operate">;
  mcp: Methods<BrowserTalosClient["mcp"], "list" | "import" | "startAuthentication" | "readAuthentication" | "updateCredentials">;
  plugin: Methods<
    BrowserTalosClient["plugin"],
    "search" | "list" | "read" | "install" | "update" | "uninstall" | "enable" | "disable"
  > & {
    sources: Methods<BrowserTalosClient["plugin"]["sources"], "add">;
  };
  turns: Methods<BrowserTalosClient["turns"], "start" | "retry" | "input" | "withdrawInput" | "events">;
};
export type TalosClientFactory = () => TalosWebClient;

let clientFactory: TalosClientFactory | undefined;

let webRoutes: { client: BrowserTalosClient; dispose: () => void } | undefined;

/** Install already provisioned keys for this Web login only. Desktop keeps its credentials in main. */
export async function configureWebComputerRoutes(keys: TrustedComputerRoutes) {
  const connection = getConnectionSettings();
  const previous = webRoutes;
  await createWebCryptoComputerRoutes(keys);
  const current = getConnectionSettings();
  if (previous !== webRoutes || connectionScope(connection) !== connectionScope(current) ||
      connection.authToken !== current.authToken) throw new DOMException("The account changed.", "AbortError");
  return installWebComputerRoutes(keys).dispose;
}

function installWebComputerRoutes(keys?: TrustedComputerRoutes) {
  const connection = getConnectionSettings();
  const baseUrl = resolveServerBaseUrl();
  if (getDesktopBridge() || connection.authStatus !== "authenticated" || !connection.authToken ||
      !connection.userId || new URL(baseUrl).protocol !== "https:") {
    throw new Error("Computer routes require an authenticated Web account over HTTPS.");
  }
  const scope = connectionScope(connection);
  const matches = () => {
    const current = getConnectionSettings();
    return current.authStatus === "authenticated" && current.authToken === connection.authToken &&
      connectionScope(current) === scope && resolveServerBaseUrl() === baseUrl && !getDesktopBridge();
  };
  const computerRoutes = deferredWebCryptoRoutes(scope, () => keys ? Promise.resolve(keys) : routeDevice(scope));
  webRoutes?.dispose();
  const client: BrowserTalosClient = createBrowserTalosClient({
    baseUrl,
    computerRoutes: { ...computerRoutes, policy: { ...computerRoutes.policy, allowStandalone: true } },
    getUserId: () => webRoutes?.client === client && matches() ? connection.userId : undefined,
    getToken: () => {
      if (webRoutes?.client !== client || !matches()) throw new DOMException("The account changed.", "AbortError");
      return connection.authToken;
    },
  });
  const releaseResources = installPreviewResources(client);
  const network = new AbortController();
  const changed = () => client.computerRoutes?.notifyNetworkChange();
  const options = { signal: network.signal };
  globalThis.addEventListener?.("online", changed, options);
  globalThis.addEventListener?.("offline", changed, options);
  (globalThis.navigator as Navigator & { connection?: EventTarget })?.connection?.addEventListener("change", changed, options);
  const unsubscribe = useAppStore.subscribe(() => { if (!matches()) dispose(); });
  function dispose() {
    unsubscribe();
    network.abort();
    releaseResources();
    if (webRoutes?.client === client) webRoutes = undefined;
    client.computerRoutes?.invalidateAuth();
  }
  webRoutes = { client, dispose };
  return webRoutes;
}

/** Use the authenticated management Server in both shells. Desktop owns its fixed HTTP relay. */
function getServerTalosClient() {
  const scope = connectionScope(getConnectionSettings());
  const desktop = getDesktopBridge();
  if (!desktop && webRoutes) return webRoutes.client;
  const connection = getConnectionSettings();
  if (!desktop && connection.authStatus === "authenticated" && connection.authToken && connection.userId &&
      new URL(resolveServerBaseUrl()).protocol === "https:") return installWebComputerRoutes().client;
  const client = createBrowserTalosClient({
    baseUrl: desktop ? DESKTOP_CLOUD_ORIGIN : resolveServerBaseUrl(),
    getToken: () => getAuthTokenForRequests(scope),
    getUserId: () => {
      const connection = getConnectionSettings();
      return connectionScope(connection) === scope && connection.authStatus === "authenticated" ? connection.userId : undefined;
    },
  });
  if (desktop) {
    const directory = client.computers;
    client.computers = {
      ...directory,
      list: (request, signal) => signal
        ? directory.list(request, signal)
        : withManagementTimeout(timeout => directory.list(request, timeout)),
      read: (request, signal) => signal
        ? directory.read(request, signal)
        : withManagementTimeout(timeout => directory.read(request, timeout)),
    };
  }
  return client;
}

function getAuthTokenForRequests(scope: string): string | undefined {
  const connection = getConnectionSettings();
  if (connectionScope(connection) !== scope) throw new DOMException("The account changed.", "AbortError");
  return connection.authStatus === "open" ? undefined : connection.authToken || undefined;
}

export function setTalosClientFactory(factory: TalosClientFactory) {
  clientFactory = factory;
}

export function resetTalosClientFactory() {
  clientFactory = undefined;
}

type ClientTarget = ProductTarget | { service: "server" };

export function getTalosClient(nodeId?: string): TalosWebClient;
export function getTalosClient(target: ClientTarget): Promise<TalosWebClient>;
export function getTalosClient(target?: string | ClientTarget): TalosWebClient | Promise<TalosWebClient> {
  const state = useAppStore.getState();
  const scope = connectionScope(state.connection);
  const selected = state.selectedComputers[scope];
  const request = typeof target === "object" ? target : undefined;
  const nodeId = typeof target === "object"
    ? ("sessionId" in target && target.sessionId ? sessionRouteComputer(target.sessionId) : undefined)
      ?? ("nodeId" in target ? target.nodeId : undefined)
      ?? ("sessionId" in target && target.sessionId ? sessionComputer(productQueries, scope, target.sessionId) : undefined)
      ?? selected
    : target ?? selected;
  const bind = (client: TalosWebClient) => nodeId ? bindComputerTarget(client, nodeId) : client;
  const bridge = getDesktopBridge();
  if (clientFactory || !bridge) {
    const server = clientFactory ? clientFactory() : getServerTalosClient();
    const client = request?.service === "server" ? server : bind(server);
    return request ? Promise.resolve(client) : !clientFactory && target === undefined ? {
      ...client,
      sessions: { ...client.sessions, get: async request =>
        (await getTalosClient({ sessionId: request.sessionId, readOnly: true })).sessions.get(request) },
    } : client;
  }

  const token = () => getAuthTokenForRequests(scope);
  const sdk = getServerTalosClient();
  // Account directory ownership is independent of the selected execution transport.
  const local = { ...createDesktopTalosClient(bridge, token), computers: sdk.computers };
  const decorateCloud = (api: BrowserTalosClient, computerId?: string): TalosWebClient => ({
    ...api,
    forComputer: id => decorateCloud(api.forComputer(id), id),
    desktop: {
      open: async params => {
        const grant = await api.desktop.open(params);
        return { ...grant, ticket: `server:${grant.ticket}` };
      },
      connect: local.desktop.connect,
    },
    files: { ...api.files, preview: {
      ...local.files.preview,
      prepare: async params => {
        const actor = actorCredentialsFromToken(token());
        if (!actor || !bridge.preview) throw new TalosApiError({
          code: "serviceUnavailable", message: "The authenticated preview service is unavailable.", localization: null,
        });
        return bridge.preview.prepareCloud(params, actor, computerId);
      },
    } },
  });
  const cloud = decorateCloud(sdk);
  if (request?.service === "server") return Promise.resolve(cloud);
  const routing = desktopProductOwner(
    local,
    cloud,
    productQueries,
    scope,
    state.connection.authStatus === "authenticated",
    async () => {
      const response = await bridge.invoke<import("@talos/sdk-core").AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null);
      if (response.status === "error") throw new TalosApiError(response.error);
      return response.data.nodeId;
    },
    nodeId ?? undefined,
  );
  if (request) return routing.resolve({ ...request, nodeId }).then(bind);
  const host = { ...local, sessions: { ...local.sessions, get: (request: Parameters<TalosWebClient["sessions"]["get"]>[0]) => routing.readSession(request.sessionId, request.passive) } };
  const client = nodeId ? bindComputerTarget(deferProductClient(host, () => routing.resolve({ nodeId })), nodeId) : host;
  return target === undefined ? { ...client, sessions: { ...client.sessions, get: request => routing.readSession(request.sessionId, request.passive) } } : client;
}
