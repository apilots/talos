import { RouteMedia } from "./route-media";
import { desktopRouteDevice } from "./route-device";
import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import { createBrowserTalosClient } from "@talos/sdk-browser";
import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import { serverFetch } from "./server-fetch";
import {
  createDesktopCloudRouteFetch,
  type DesktopIpcComputerRoutesOptions,
} from "./desktop-computer-routes";
import { ipcMain, protocol, shell } from "electron";

import { isAppIconId } from "../../shared/app-icons";
import { PreviewBrowserHost } from "./preview-browser";
import { cloudPreviewResource } from "./preview-resource";
import { FilePreviewProtocol } from "./file-preview-protocol";
import {desktopWindows,isDesktopRenderer} from "./desktop-window";
import {desktopMediaHost} from "./desktop-media";
import {desktopBrowserHost} from "./browser-host";
import { clearAccountBrowsingData } from "./browser-website";
import { desktopBrowserImportService, type BrowserImportService } from "./browser-import";
import type { BrowserImportSelection, DesktopBrowserRequest } from "@talos/sdk-app-server/desktop";
import type { DesktopAppServerController } from "./app-server-controller";
import type { DesktopAppIcons } from "./desktop-app-icons";
import { assertDesktopRendererInvoke } from "./ipc-guard";
import { DesktopUpdates, isUpdatePage } from "./desktop-updates";
import { TALOS_IPC, type TalosRuntimeState } from "./ipc";

export function registerDesktopIpcHandlers(
  runtime: DesktopAppServerController,
  appIcons: Pick<DesktopAppIcons, "setAppIcon">,
  updates: Pick<DesktopUpdates, "settings" | "check" | "install">,
  browserImport: Pick<
    BrowserImportService,
    "listSources" | "importData" | "queryHistory" | "lookupPasswordSummaries" | "resolvePasswordForFill"
  > = desktopBrowserImportService,
  computerRoutes?: DesktopIpcComputerRoutesOptions,
): void {
  ipcMain.handle(TALOS_IPC.updateSettings, (event, channel: unknown) => ipcResponse(() => {
    assertProductRenderer(event);
    if (!isUpdatePage(event.sender.getURL())) return null;
    if (channel !== undefined && channel !== "stable" && channel !== "nightly") throw new Error("Invalid update channel");
    return updates.settings(channel);
  }, "Could not access desktop update settings."));
  ipcMain.handle(TALOS_IPC.updateCheck, event => ipcResponse(async () => {
    assertProductRenderer(event);
    return isUpdatePage(event.sender.getURL()) ? await updates.check() : null;
  }, "Could not check for desktop updates."));
  ipcMain.handle(TALOS_IPC.updateInstall, (event, locale: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    if (!isUpdatePage(event.sender.getURL())) throw new Error("Updates require the packaged renderer");
    await updates.install(typeof locale === "string" && locale.startsWith("zh"));
    return null;
  }, "Could not install the desktop update."));
  const browserPreviews = new PreviewBrowserHost(session => filePreviews.installSession(session), TALOS_IPC.previewBrowserState);
  const filePreviews = new FilePreviewProtocol(runtime, () => browserPreviews.clear());
  const cloudFetch = serverFetch(runtime);
  const media = new RouteMedia();
  const device = desktopRouteDevice(runtime, cloudFetch, media);
  const routes = computerRoutes
    ? createDesktopCloudRouteFetch(runtime, cloudFetch, { ...computerRoutes, media })
    : undefined;
  const protocolFetch = routes ?? device.send;
  ipcMain.handle(TALOS_IPC.routeNetworkChanged, event => {
    assertProductRenderer(event);
    (routes ?? device).notifyNetworkChange();
  });
  protocol.handle("talos-cloud", async request => {
    const pathname = new URL(request.url).pathname;
    if (request.method === "POST" && pathname === "/v1/auth/logout") {
      await filePreviews.clear();
    }
    const revokeMatch = request.method === "DELETE" ? /^\/v1\/connections\/devices\/([^/]+)$/.exec(pathname) : null;
    const accountBefore = runtime.routeAccount;
    const customKeyBefore = routes ? computerRoutes?.computerRoutes.deviceProof.getDeviceKeyId() ?? "" : "";
    const response = await protocolFetch(request);
    if (revokeMatch && response.ok) {
      let revokedKey = "";
      try {
        revokedKey = decodeURIComponent(revokeMatch[1]);
      } catch {
        revokedKey = "";
      }
      const retiredAccount = Boolean(accountBefore && (accountBefore.signal.aborted || runtime.routeAccount !== accountBefore));
      const retiredCustom = Boolean(routes && revokedKey && (!customKeyBefore || customKeyBefore === revokedKey));
      if (retiredAccount || retiredCustom) {
        await filePreviews.clear();
      }
    }
    // Fetch has already decoded the network response body.
    const headers = new Headers(response.headers);
    headers.delete("content-encoding");
    headers.delete("content-length");
    headers.set("Access-Control-Allow-Origin", "*");
    return new Response(response.body, { status: response.status, headers });
  });
  ipcMain.handle(TALOS_IPC.previewPrepareCloud, (event, request: AppProtocol.FilePreviewPrepareRequest, credentials: unknown, computerId?: unknown) =>
    ipcResponse(async () => {
      assertProductRenderer(event);
      const { actorCredentials } = assertDesktopRendererInvoke("file/preview/prepare", request, { actorCredentials: credentials });
      if (!actorCredentials) throw new Error("A signed-in user is required for a cloud preview.");
      const actor = await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials });
      const account = runtime.routeAccount;
      if (!account || account.userId !== actor.user.user_id || account.signal.aborted) {
        throw new TalosApiError({
          code: AppProtocol.ErrorCode.Unauthenticated,
          message: "The desktop account changed.",
          localization: null,
        });
      }
      await filePreviews.accountChanged(actor.user.user_id, actorCredentials);
      if (account.signal.aborted || runtime.routeAccount !== account) {
        throw new TalosApiError({
          code: AppProtocol.ErrorCode.Unauthenticated,
          message: "The desktop account changed.",
          localization: null,
        });
      }
      const epoch = filePreviews.epoch;
      const activeToken = () => (
        !account.signal.aborted && runtime.routeAccount === account && account.userId === actor.user.user_id
          ? account.token
          : undefined
      );
      const activeUserId = () => (activeToken() ? account.userId : undefined);
      const client = createBrowserTalosClient({
        baseUrl: DESKTOP_CLOUD_ORIGIN,
        fetch: protocolFetch,
        getToken: activeToken,
        getUserId: activeUserId,
      });
      if (computerId !== undefined && (typeof computerId !== "string" || !computerId.trim() || computerId.length > 128)) {
        throw new TalosApiError({ code: AppProtocol.ErrorCode.InvalidRequest, message: "Invalid Computer identity.", localization: null });
      }
      const product = typeof computerId === "string" ? client.forComputer(computerId) : client;
      const descriptor = await product.files.preview.prepare(request);
      if (account.signal.aborted || runtime.routeAccount !== account || filePreviews.epoch !== epoch) {
        if (activeToken()) {
          void product.files.preview.close(
            { previewId: descriptor.previewId },
            AbortSignal.any([account.signal, AbortSignal.timeout(5_000)]),
          ).catch(() => undefined);
        }
        throw new TalosApiError({
          code: AppProtocol.ErrorCode.Unauthenticated,
          message: "The desktop account changed.",
          localization: null,
        });
      }
      const native = { ...descriptor, previewId: "server-" + descriptor.previewId };
      filePreviews.remember(native, actorCredentials, event.sender, epoch, {
        resource: typeof computerId === "string"
          ? cloudPreviewResource(protocolFetch, computerId, descriptor.previewId, activeToken)
          : undefined,
        read: part => {
          if (!activeToken()) {
            return Promise.reject(new TalosApiError({
              code: AppProtocol.ErrorCode.Unauthenticated,
              message: "The desktop account changed.",
              localization: null,
            }));
          }
          return product.files.preview.read({ ...part, previewId: descriptor.previewId });
        },
        close: () => {
          if (!activeToken()) return Promise.resolve({ closed: false });
          return product.files.preview.close(
            { previewId: descriptor.previewId },
            AbortSignal.any([account.signal, AbortSignal.timeout(5_000)]),
          );
        },
      }, account.signal);
      return native;
    }));
  filePreviews.install();
  ipcMain.handle(TALOS_IPC.previewBrowser, (event, operation: unknown) => ipcResponse(async () => {
    assertProductRenderer(event); return browserPreviews.operate(operation, event.sender);
  }));
  ipcMain.handle(TALOS_IPC.previewTargets, (event, resource: unknown) => ipcResponse(async () => {
    assertProductRenderer(event); return filePreviews.targets(resource, event.sender);
  }));
  ipcMain.handle(TALOS_IPC.previewOpen, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event); await filePreviews.open(request, event.sender);
  }));
  ipcMain.handle(TALOS_IPC.setAppIcon, (event, id: unknown) => ipcResponse(() => {
    assertProductRenderer(event);
    if (!isAppIconId(id)) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "Choose a built-in desktop app icon.",
        localization: null,
      });
    }
    appIcons.setAppIcon(id);
    return null;
  }, "The desktop app icon could not be applied; technical details are available in the desktop log."));
  ipcMain.handle(TALOS_IPC.browserRequest, (event,request:DesktopBrowserRequest) => ipcResponse(async()=>{
    const workspace=desktopBrowserHost.workspace;
    if(event.senderFrame!==event.sender.mainFrame || !workspace.accepts(event.sender))throw new Error("Only the product renderer may present browser targets.");
    if(request.kind==="clearBrowsingData"){
      const options=assertDesktopRendererInvoke("user/current",{}, {actorCredentials:request.actorCredentials});
      const actor=await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current",{}, {actorCredentials:options.actorCredentials});
      await clearAccountBrowsingData(actor.user.user_id);
      return null;
    }
    if(request.kind!=="bind")return workspace.request(request);
    workspace.unbind();const version=workspace.contextVersion;
    const options=assertDesktopRendererInvoke("user/current",{}, {actorCredentials:request.actorCredentials});
    const actor=await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current",{}, {actorCredentials:options.actorCredentials});
    if(!workspace.accepts(event.sender)||workspace.contextVersion!==version)throw new Error("Browser workspace binding superseded.");
    return workspace.bind(actor.user.user_id);
  }));
  ipcMain.handle(TALOS_IPC.browserImportListSources, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    const credentials = extractActorCredentialsField(request);
    const options = assertDesktopRendererInvoke("user/current", {}, { actorCredentials: credentials });
    await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials: options.actorCredentials });
    return browserImport.listSources();
  }, "Could not inspect installed browsers on this Computer."));
  ipcMain.handle(TALOS_IPC.browserImportRun, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    const parsed = parseBrowserImportRequest(request);
    const options = assertDesktopRendererInvoke("user/current", {}, { actorCredentials: parsed.actorCredentials });
    const actor = await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials: options.actorCredentials });
    return browserImport.importData(actor.user.user_id, parsed.profileId, parsed.selection);
  }, "Could not import browser data; technical details are available in the desktop log."));
  ipcMain.handle(TALOS_IPC.browserImportQueryHistory, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    const parsed = parseBrowserHistoryQueryRequest(request);
    const options = assertDesktopRendererInvoke("user/current", {}, { actorCredentials: parsed.actorCredentials });
    const actor = await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials: options.actorCredentials });
    return browserImport.queryHistory(actor.user.user_id, { query: parsed.query, limit: parsed.limit });
  }, "Could not read imported browser history."));
  ipcMain.handle(TALOS_IPC.browserImportLookupPasswords, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    const parsed = parseBrowserPasswordLookupRequest(request);
    const options = assertDesktopRendererInvoke("user/current", {}, { actorCredentials: parsed.actorCredentials });
    const actor = await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials: options.actorCredentials });
    return browserImport.lookupPasswordSummaries(actor.user.user_id, parsed.origin);
  }, "Could not inspect saved browser credentials."));
  ipcMain.handle(TALOS_IPC.browserImportFillPassword, (event, request: unknown) => ipcResponse(async () => {
    assertProductRenderer(event);
    const parsed = parseBrowserPasswordFillRequest(request);
    const options = assertDesktopRendererInvoke("user/current", {}, { actorCredentials: parsed.actorCredentials });
    const actor = await runtime.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, { actorCredentials: options.actorCredentials });
    const credential = await browserImport.resolvePasswordForFill(actor.user.user_id, parsed.credentialId);
    if (!credential) {
      throw new TalosApiError({
        code: AppProtocol.ErrorCode.InvalidRequest,
        message: "Saved credential is no longer available.",
        localization: null,
      });
    }
    const filled = await desktopBrowserHost.fillAccountCredential(actor.user.user_id, parsed.tabId, credential);
    return { filled };
  }, "Could not fill the saved browser password."));
  ipcMain.handle(TALOS_IPC.desktopFrameAck,(event,requestId:unknown)=>{if(typeof requestId!=="string"||event.senderFrame!==event.sender.mainFrame)throw new Error("Invalid media acknowledgement.");desktopMediaHost.acknowledge(requestId,event.sender);});
  ipcMain.handle(TALOS_IPC.connect, () => ipcResponse(() => runtime.connect()));
  ipcMain.handle(
    TALOS_IPC.invoke,
    (event, method: unknown, params: unknown, options: unknown) => ipcResponse(async () => {
      assertProductRenderer(event);
      const invokeOptions = assertDesktopRendererInvoke(method, params, options);
      const stream=typeof params==="object" && params!==null && "streamId" in params ? String(params.streamId):null;
      if (stream?.startsWith("route:") && typeof method === "string" && method.startsWith("desktop/stream")) {
        return media.invoke(method, params, event.sender, invokeOptions.actorCredentials?.credential.token);
      }
      if(method==="desktop/streamOpen"&&stream)desktopMediaHost.own(stream,event.sender,()=>{
        void runtime.invoke("desktop/streamClose",{streamId:stream},{actorCredentials:invokeOptions.actorCredentials})
          .catch(error=>console.error("Desktop media cleanup failed",error));
      });
      if (method === "auth/logout" || method === "auth/session/clear") await filePreviews.clear();
      if (method === "file/preview/read") {
        const part = params as AppProtocol.FilePreviewReadRequest;
        const cloud = filePreviews.cloudResource(part.previewId, event.sender);
        if (cloud) return cloud.read(part);
      }
      if (method === "file/preview/close") {
        const part = params as AppProtocol.FilePreviewCloseRequest;
        const cloud = filePreviews.cloudResource(part.previewId, event.sender);
        filePreviews.forget(part.previewId);
        if (cloud) return cloud.close(part);
      }
      const previewEpoch = filePreviews.epoch;
      const previewAccount = runtime.routeAccount;
      try {
        const result = await runtime.invoke(invokeOptions.method, params, {actorCredentials:invokeOptions.actorCredentials});
        if (method === "file/preview/prepare") {
          const accountSignal = previewAccount?.signal ?? runtime.routeAccount?.signal;
          filePreviews.remember(result as AppProtocol.FilePreviewDescriptor, invokeOptions.actorCredentials, event.sender, previewEpoch, undefined, accountSignal);
        }
        if (method === "user/current") await filePreviews.accountChanged((result as AppProtocol.UserCurrentResponse).user.user_id, invokeOptions.actorCredentials);
        if (method === "auth/session/read") await filePreviews.retainAccount((result as AppProtocol.AuthSessionReadResponse).session?.user.user_id ?? null);
        if (method === "auth/login/status" && (result as AppProtocol.CloudLoginStatusResponse).status === "authenticated") await filePreviews.clear();
        return result;
      } catch(error) {if(method==="desktop/streamOpen"&&stream)desktopMediaHost.release(stream,event.sender);throw error;}
      finally {if(method==="desktop/streamClose"&&stream)desktopMediaHost.release(stream,event.sender,false);}
    }),
  );
  ipcMain.handle(TALOS_IPC.openExternal, (_event, url: unknown) => {
    if (typeof url !== "string") {
      throw new Error("External URL must be a string.");
    }
    const parsed = new URL(url);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new Error(`External URL protocol is not allowed: ${parsed.protocol}`);
    }
    return shell.openExternal(parsed.toString());
  });
}

function assertProductRenderer(event: Electron.IpcMainInvokeEvent): void {
  if (event.senderFrame !== event.sender.mainFrame || !isDesktopRenderer(event.sender)) throw new Error("Only the product renderer may invoke Desktop APIs.");
}

function extractActorCredentialsField(request: unknown): unknown {
  if (request === undefined || request === null) return null;
  if (typeof request !== "object" || Array.isArray(request)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser import request.",
      localization: null,
    });
  }
  return (request as { actorCredentials?: unknown }).actorCredentials ?? null;
}

function parseBrowserImportRequest(request: unknown): {
  profileId: string;
  selection: BrowserImportSelection;
  actorCredentials: unknown;
} {
  if (!request || typeof request !== "object" || Array.isArray(request)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser import request.",
      localization: null,
    });
  }
  const raw = request as Record<string, unknown>;
  const profileId = raw.profileId;
  if (typeof profileId !== "string" || !/^profile-[a-f0-9]{24}$/.test(profileId)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser profile identifier.",
      localization: null,
    });
  }
  const sel = raw.selection;
  if (!sel || typeof sel !== "object" || Array.isArray(sel)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser import selection.",
      localization: null,
    });
  }
  const selectionRecord = sel as Record<string, unknown>;
  if (
    typeof selectionRecord.passwords !== "boolean" ||
    typeof selectionRecord.cookies !== "boolean" ||
    typeof selectionRecord.history !== "boolean" ||
    typeof selectionRecord.extensions !== "boolean"
  ) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser import selection.",
      localization: null,
    });
  }
  return {
    profileId,
    selection: {
      passwords: selectionRecord.passwords,
      cookies: selectionRecord.cookies,
      history: selectionRecord.history,
      extensions: selectionRecord.extensions,
    },
    actorCredentials: raw.actorCredentials ?? null,
  };
}

function parseBrowserHistoryQueryRequest(request: unknown): {
  query?: string;
  limit?: number;
  actorCredentials: unknown;
} {
  if (request === undefined || request === null) {
    return { actorCredentials: null };
  }
  if (typeof request !== "object" || Array.isArray(request)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser history query request.",
      localization: null,
    });
  }
  const raw = request as Record<string, unknown>;
  if (raw.query !== undefined && (typeof raw.query !== "string" || raw.query.length > 256)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser history query.",
      localization: null,
    });
  }
  if (
    raw.limit !== undefined &&
    (typeof raw.limit !== "number" || !Number.isInteger(raw.limit) || raw.limit < 1 || raw.limit > 200)
  ) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser history limit.",
      localization: null,
    });
  }
  return {
    query: raw.query,
    limit: raw.limit,
    actorCredentials: raw.actorCredentials ?? null,
  };
}

function parseBrowserPasswordLookupRequest(request: unknown): {
  origin: string;
  actorCredentials: unknown;
} {
  if (!request || typeof request !== "object" || Array.isArray(request)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid credential lookup request.",
      localization: null,
    });
  }
  const raw = request as Record<string, unknown>;
  if (typeof raw.origin !== "string" || !raw.origin.trim() || raw.origin.length > 512) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid credential origin.",
      localization: null,
    });
  }
  try {
    const parsed = new URL(raw.origin);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new Error("Unsupported scheme");
    }
  } catch {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid credential origin.",
      localization: null,
    });
  }
  return { origin: raw.origin, actorCredentials: raw.actorCredentials ?? null };
}

function parseBrowserPasswordFillRequest(request: unknown): {
  tabId: string;
  credentialId: string;
  actorCredentials: unknown;
} {
  if (!request || typeof request !== "object" || Array.isArray(request)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid credential fill request.",
      localization: null,
    });
  }
  const raw = request as Record<string, unknown>;
  if (typeof raw.tabId !== "string" || !raw.tabId.trim() || raw.tabId.length > 64) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid browser tab identifier.",
      localization: null,
    });
  }
  if (typeof raw.credentialId !== "string" || !/^cred-[a-f0-9]{24}$/.test(raw.credentialId)) {
    throw new TalosApiError({
      code: AppProtocol.ErrorCode.InvalidRequest,
      message: "Invalid saved credential identifier.",
      localization: null,
    });
  }
  return { tabId: raw.tabId, credentialId: raw.credentialId, actorCredentials: raw.actorCredentials ?? null };
}

/** Preserve the public envelope across IPC; native Error properties do not survive it. */
async function ipcResponse<T>(
  operation: () => T | Promise<T>,
  failureMessage = "The desktop backend connection failed; technical details are available in the desktop log.",
): Promise<AppProtocol.ApiResponse<T>> {
  try {
    return { status: "success", data: await operation() };
  } catch (error) {
    if (error instanceof TalosApiError) {
      return { status: "error", error: error.apiError };
    }
    console.error("Desktop IPC operation failed", error);
    return { status: "error", error: {
      code: AppProtocol.ErrorCode.InternalError,
      message: failureMessage,
      localization: null,
    } };
  }
}

export function broadcastTimelineEvent(event: AppProtocol.TimelineEvent, subscriptionId: string): void {
  for (const {view} of desktopWindows) {
    view.webContents.send(TALOS_IPC.event, { event, subscriptionId } satisfies AppProtocol.TimelineEventNotification);
  }
}

export function broadcastSubscriptionTerminated(notification: AppProtocol.SubscriptionTerminatedNotification): void {
  for (const {view} of desktopWindows) {
    view.webContents.send(TALOS_IPC.subscriptionTerminated, notification);
  }
}

export function broadcastRuntimeState(state: TalosRuntimeState): void {
  for (const {view} of desktopWindows) {
    view.webContents.send(TALOS_IPC.runtimeState, state);
  }
}

export function broadcastActiveTurnChanged(notification: AppProtocol.SubscribedActiveTurnChanged): void {
  for (const {view} of desktopWindows) view.webContents.send(TALOS_IPC.activeTurnChanged, notification);
}
export function broadcastMessageQueueChanged(notification: AppProtocol.SubscribedMessageQueueChanged): void {
  for (const {view} of desktopWindows) view.webContents.send(TALOS_IPC.messageQueueChanged, notification);
}

export function broadcastAutomationChanged(notification: AppProtocol.SubscribedAutomationChanged): void {
  for (const {view} of desktopWindows) view.webContents.send(TALOS_IPC.automationChanged, notification);
}
