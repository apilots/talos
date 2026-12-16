import type { AppProtocol } from "@talos/sdk-core";
import type { AppIconDesktopBridge } from "../../shared/app-icons";

import type { DesktopUpdateBridge } from "../../shared/desktop-updates";

export const TALOS_IPC = {
  updateCheck: "talos:update-check",
  updateInstall: "talos:update-install",
  updateChanged: "talos:update-changed",
  browserRequest: "talos:browser-workspace-request",
  browserState: "talos:browser-workspace-state",
  desktopFrame:"talos:desktop-frame",
  desktopFrameAck:"talos:desktop-frame-ack",
  connect: "talos:connect",
  workerIdentity: "desktop/workerIdentity",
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
  preview: import("@talos/sdk-app-server/desktop").DesktopPreviewBridge;
  browserWorkspace: import("@talos/sdk-app-server/desktop").DesktopBrowserBridge;
  onDesktopFrame(handler:(frame:AppProtocol.DesktopMediaFrame)=>void):()=>void;
  workerIdentity(): Promise<AppProtocol.ApiResponse<AppProtocol.DesktopWorkerIdentityResponse>>;
  connect(): Promise<AppProtocol.ApiResponse<AppProtocol.InitializeResponse>>;
  invoke<T>(
    method: AppProtocol.ClientMethod,
    params: unknown,
    options?: { actorCredentials?: AppProtocol.ActorCredentials | null },
  ): Promise<AppProtocol.ApiResponse<T>>;
  openExternal(url: string): Promise<void>;
  onActiveTurnChanged(handler: (notification: AppProtocol.SessionActiveTurnChangedNotification) => void): () => void;
  onAutomationChanged(handler: (notification: AppProtocol.AutomationChangedNotification) => void): () => void;
  onMessageQueueChanged(handler: (notification: AppProtocol.MessageQueueChangedNotification) => void): () => void;
  onEvent(handler: (event: AppProtocol.TimelineEvent) => void): () => void;
  onSubscriptionTerminated(handler: (notification: AppProtocol.SubscriptionTerminatedNotification) => void): () => void;
  onRuntimeState(handler: (state: TalosRuntimeState) => void): () => void;
}
