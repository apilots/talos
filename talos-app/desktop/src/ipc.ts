import type { AppProtocol } from "@talos/sdk-core";
import type { AppIconDesktopBridge } from "../../shared/app-icons";

import type { DesktopUpdateBridge } from "../../shared/desktop-updates";

export const TALOS_IPC = {
  routeDevice: "talos:route-device",
  routeNetworkChanged: "talos:route-network-changed",
  updateSettings: "talos:update-settings",
  updateCheck: "talos:update-check",
  updateInstall: "talos:update-install",
  updateChanged: "talos:update-changed",
  browserRequest: "talos:browser-workspace-request",
  browserState: "talos:browser-workspace-state",
  browserImportListSources: "talos:browser-import-list-sources",
  browserImportRun: "talos:browser-import-run",
  browserImportQueryHistory: "talos:browser-import-query-history",
  browserImportLookupPasswords: "talos:browser-import-lookup-passwords",
  browserImportFillPassword: "talos:browser-import-fill-password",
  desktopFrame:"talos:desktop-frame",
  desktopFrameAck:"talos:desktop-frame-ack",
  connect: "talos:connect",
  event: "talos:event",
  activeTurnChanged: "talos:active-turn-changed",
  messageQueueChanged: "talos:message-queue-changed",
  automationChanged: "talos:automation-changed",
  invoke: "talos:invoke",
  openExternal: "talos:open-external",
  previewPrepareCloud: "talos:preview-prepare-cloud",
  previewTargets: "talos:preview-targets",
  previewOpen: "talos:preview-open",
  previewBrowser: "talos:preview-browser",
  previewBrowserState: "talos:preview-browser-state",
  runtimeState: "talos:runtime-state",
  setAppIcon: "talos:set-app-icon",
  subscriptionTerminated: "talos:subscription-terminated",
} as const;

export type {  TalosRuntimeState } from "@talos/sdk-app-server/desktop";
import type { TalosRuntimeState } from "@talos/sdk-app-server/desktop";

export interface TalosDesktopBridge extends AppIconDesktopBridge, DesktopUpdateBridge {
  routeDevice(importHosts: boolean): Promise<string | null>;
  preview: import("@talos/sdk-app-server/desktop").DesktopPreviewBridge;
  browserWorkspace: import("@talos/sdk-app-server/desktop").DesktopBrowserBridge;
  browserImport: import("@talos/sdk-app-server/desktop").DesktopBrowserImportBridge;
  onDesktopFrame(handler:(frame:AppProtocol.DesktopMediaFrame)=>void):()=>void;
  connect(): Promise<AppProtocol.ApiResponse<AppProtocol.InitializeResponse>>;
  invoke<T>(
    method: AppProtocol.ClientMethod,
    params: unknown,
    options?: { actorCredentials?: AppProtocol.ActorCredentials | null },
  ): Promise<AppProtocol.ApiResponse<T>>;
  openExternal(url: string): Promise<void>;
  onActiveTurnChanged(handler: (notification: AppProtocol.SubscribedActiveTurnChanged) => void): () => void;
  onAutomationChanged(handler: (notification: AppProtocol.SubscribedAutomationChanged) => void): () => void;
  onMessageQueueChanged(handler: (notification: AppProtocol.SubscribedMessageQueueChanged) => void): () => void;
  onEvent(handler: (event: AppProtocol.TimelineEvent, subscriptionId: string) => void): () => void;
  onSubscriptionTerminated(handler: (notification: AppProtocol.SubscriptionTerminatedNotification) => void): () => void;
  onRuntimeState(handler: (state: TalosRuntimeState) => void): () => void;
}
