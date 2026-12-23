import { AppProtocol, TalosApiError } from "@talos/sdk-core";
import {
  createDesktopMainAppServerBridge,
  type AppServerClientOptions,
  type DesktopMainAppServerBridge,
} from "@talos/sdk-app-server/desktop-main";

import { versionBlockReader, type VersionBlock } from "./version-block-reader";
import type { TalosRuntimeState } from "./ipc";

export interface AppServerBridge {
  connect(): Promise<AppProtocol.InitializeResponse>;
  close(): Promise<void>;
  invoke<T>(
    method: AppProtocol.ClientMethod,
    params: unknown,
    options?: { actorCredentials?: AppProtocol.ActorCredentials | null },
  ): Promise<T>;
  onNotification(handler: (notification: AppProtocol.JsonRpcNotification) => void): () => void;
  onEvent(handler: (event: AppProtocol.TimelineEvent) => void): () => void;
  onSubscriptionTerminated(handler: (notification: AppProtocol.SubscriptionTerminatedNotification) => void): () => void;
  onError(handler: (error: Error) => void): () => void;
  onExit(handler: (status: { code: number | null; signal: NodeJS.Signals | null }) => void): () => void;
  onStderr(handler: (chunk: string) => void): () => void;
  onServerRequest(
    handler: (request: AppProtocol.JsonRpcRequest) => unknown,
  ): () => void;
}

export interface DesktopAppServerControllerOptions extends AppServerClientOptions {
  bridgeFactory?: (options: AppServerClientOptions) => AppServerBridge;
  onActiveTurnChanged?: (notification: AppProtocol.SessionActiveTurnChangedNotification) => void;
  onAutomationChanged?: (notification: AppProtocol.AutomationChangedNotification) => void;
  onMessageQueueChanged?: (notification: AppProtocol.MessageQueueChangedNotification) => void;
  onEvent?: (event: AppProtocol.TimelineEvent) => void;
  onSubscriptionTerminated?: (notification: AppProtocol.SubscriptionTerminatedNotification) => void;
  onRuntimeState?: (state: TalosRuntimeState) => void;
  onServerRequest?: (request: AppProtocol.JsonRpcRequest) => unknown;
  restartDelayMs?: number;
  /** Enable host enrollment only for the packaged Desktop composition. */
  desktopHost?: boolean;
  onVersionBlock?: (block: VersionBlock) => void;
}

interface SubscriptionReplayState {
  userId: string | null;
  sessionId: string;
  turnId: string | null;
  // The renderer keeps its first acknowledgement across app-server restarts.
  rendererId: string | null;
  backendId: string | null;
  replayLimit: number | null;
  lastEventId: string | null;
  closeWhenIdle: boolean | null;
  closeOnTerminal: boolean | null;
}

export class DesktopAppServerController {
  private bridge?: AppServerBridge;
  private initializeResponse?: AppProtocol.InitializeResponse;
  private runtimeState?: TalosRuntimeState;
  private reconnecting?: Promise<void>;
  private closed = false;
  private versionBlock?: Error;
  private subscriptionEpoch = 0;
  private subscriptionAccount?: { token: string; userId: string };
  private subscriptionAccountRequest?: { token: string; response: Promise<string> };
  private readonly subscriptions = new Map<string, SubscriptionReplayState>();
  private readonly sessionsByRendererId = new Map<string, string>();

  constructor(private readonly options: DesktopAppServerControllerOptions) {}

  async connect(): Promise<AppProtocol.InitializeResponse> {
    if (this.versionBlock) throw this.versionBlock;
    if (this.initializeResponse) {
      // A reloaded renderer has a new listener but the same native runtime.
      // Replay its current health, including errors, rather than inferring ready.
      if (this.runtimeState) this.options.onRuntimeState?.(this.runtimeState);
      return this.initializeResponse;
    }
    this.closed = false;
    this.emitRuntimeState("starting", null);
    const bridge = this.ensureBridge();
    const response = await bridge.connect();
    if (this.closed || this.bridge !== bridge) return response;
    if (this.options.desktopHost && response.server_info.auth_enabled) {
      await bridge.invoke<AppProtocol.AuthSessionReadResponse>("auth/session/read", {});
      if (this.closed || this.bridge !== bridge) return response;
      this.initializeResponse = response;
      this.emitRuntimeState("ready", null);
      return response;
    }
    this.initializeResponse = response;
    this.emitRuntimeState("ready", null);
    return response;
  }

  async invoke<T>(
    method: AppProtocol.ClientMethod,
    params: unknown,
    options?: { actorCredentials?: AppProtocol.ActorCredentials | null },
  ): Promise<T> {
    const clearingAuth = method === "auth/logout" || method === "auth/session/clear";
    if (clearingAuth) this.clearSubscriptions();
    while (!clearingAuth && this.reconnecting) await this.reconnecting;
    const bridge = this.ensureBridge();
    const epoch = this.subscriptionEpoch;
    // Sign-out waits only for the handshake, never for an in-flight replay.
    if (clearingAuth) await bridge.connect();
    const userId = method === "event/subscribe" && this.initializeResponse?.server_info.auth_enabled
      ? await this.readSubscriptionAccount(bridge, options)
      : null;

    const effectiveParams = method === "event/unsubscribe"
      ? this.resolveUnsubscribeParams(params as AppProtocol.EventUnsubscribeRequest)
      : params;
    const previous = method === "event/subscribe" ? this.subscriptions.get((params as AppProtocol.SubscribeTimelineRequest).sessionId) : undefined;
    const subscription = method === "event/subscribe" && epoch === this.subscriptionEpoch && this.bridge === bridge && !this.closed
      ? this.beginSubscription(params as AppProtocol.SubscribeTimelineRequest, userId)
      : undefined;
    let result: T;
    try {
      result = await bridge.invoke<T>(method, effectiveParams, options);
    } catch (error) {
      if (subscription && this.subscriptions.get(subscription.sessionId) === subscription) {
        if (previous) this.subscriptions.set(subscription.sessionId, previous);
        else this.subscriptions.delete(subscription.sessionId);
      }
      throw error;
    }
    const current = !this.closed && this.bridge === bridge && epoch === this.subscriptionEpoch;
    if (method === "user/current" && current) {
      const token = options?.actorCredentials?.credential.token;
      if (token) this.subscriptionAccount = { token, userId: (result as AppProtocol.UserCurrentResponse).user.user_id };
    }
    if (clearingAuth && current) this.clearSubscriptions();
    if (method === "auth/login/status" && current) {
      const login = result as AppProtocol.CloudLoginStatusResponse;
      if (login.status === "authenticated") this.clearSubscriptions();
    }
    if (method === "auth/session/read" && current) {
      this.retainAccountSubscriptions((result as AppProtocol.AuthSessionReadResponse).session?.user.user_id ?? null);
    }
    if (subscription && this.subscriptions.get(subscription.sessionId) === subscription) {
      if (previous?.rendererId) this.sessionsByRendererId.delete(previous.rendererId);
      subscription.rendererId = (result as AppProtocol.SubscribeTimelineResponse).subscriptionId;
      subscription.backendId = subscription.rendererId;
      this.sessionsByRendererId.set(subscription.rendererId, subscription.sessionId);
    }
    if (method === "event/unsubscribe") {
      this.forgetSubscription((params as AppProtocol.EventUnsubscribeRequest).subscriptionId);
    }
    return result;
  }

  async close(): Promise<void> {
    this.closed = true;
    const bridge = this.bridge;
    this.bridge = undefined;
    this.initializeResponse = undefined;
    this.clearSubscriptions();
    await bridge?.close();
    this.emitRuntimeState("stopped", null);
  }

  private ensureBridge(): AppServerBridge {
    if (this.versionBlock) throw this.versionBlock;
    if (this.bridge) {
      return this.bridge;
    }

    const bridge = this.createBridge();
    bridge.onNotification((notification) => {
      if (this.bridge !== bridge) return;
      if (notification.method === "session/activeTurnChanged") {
        const change = notification.params as AppProtocol.SessionActiveTurnChangedNotification;
        if (this.subscriptions.has(change.sessionId)) this.options.onActiveTurnChanged?.(change);
        return;
      }
      if (notification.method === "automation/changed") {
        const change = notification.params as AppProtocol.AutomationChangedNotification;
        if (this.subscriptions.has(change.sessionId)) this.options.onAutomationChanged?.(change);
        return;
      }
      if (notification.method === "messageQueue/changed") {
        const change = notification.params as AppProtocol.MessageQueueChangedNotification;
        if (this.subscriptions.has(change.sessionId)) this.options.onMessageQueueChanged?.(change);
        return;
      }
      // Computer registration describes cloud reachability, not this local
      // process or its stdio transport. Its failures are reported by the native
      // registration owner; neither failure nor recovery changes runtime health.
    });
    bridge.onEvent((event) => { if (this.bridge === bridge) this.handleEvent(event); });
    bridge.onSubscriptionTerminated((notification) => { if (this.bridge === bridge) this.handleSubscriptionTerminated(notification); });
    bridge.onError((error) => { if (this.bridge === bridge) this.handleError(error); });
    const version = versionBlockReader(block => {
      if (!this.closed) this.options.onVersionBlock?.(block);
    });
    bridge.onExit(status => {
      if (this.bridge !== bridge) return;
      this.handleExit(status);
      if (status.code === 78) version.blocked();
    });
    bridge.onStderr((chunk) => {
      version.stderr(chunk);
      if (chunk.trim()) {
        console.error("App-server diagnostics:", chunk.trim());
      }
    });
    bridge.onServerRequest((request) => this.handleServerRequest(request));
    this.bridge = bridge;
    return bridge;
  }

  private createBridge(): AppServerBridge {
    const bridgeFactory =
      this.options.bridgeFactory ??
      ((options: AppServerClientOptions): DesktopMainAppServerBridge =>
        createDesktopMainAppServerBridge(options));
    return bridgeFactory(this.options.desktopHost
      ? { ...this.options, args: ["--desktop-host", ...(this.options.args ?? [])] }
      : this.options);
  }

  private handleEvent(event: AppProtocol.TimelineEvent): void {
    const subscription = this.subscriptions.get(event.event.data.identity.sessionId);
    if (!subscription) return;
    subscription.lastEventId = event.eventId;
    this.options.onEvent?.(event);
  }

  private handleSubscriptionTerminated(notification: AppProtocol.SubscriptionTerminatedNotification): void {
    const subscription = this.subscriptions.get(notification.sessionId);
    if (!subscription) return;
    if (subscription.backendId !== null && subscription.backendId !== notification.subscriptionId) return;
    this.subscriptions.delete(notification.sessionId);
    if (subscription.rendererId) this.sessionsByRendererId.delete(subscription.rendererId);
    this.options.onSubscriptionTerminated?.({
      ...notification,
      subscriptionId: subscription.rendererId ?? notification.subscriptionId,
    });
  }

  private handleError(error: unknown): void {
    console.error("App-server transport failed:", error);
    const message = "The app-server event stream failed. Please reconnect.";
    this.publishRuntimeState({ kind: "error", message, error: error instanceof TalosApiError ? error.apiError : null });
    for (const subscription of [...this.subscriptions.values()]) {
      if (subscription.rendererId === null) { this.subscriptions.delete(subscription.sessionId); continue; }
      this.handleSubscriptionTerminated({
        subscriptionId: subscription.backendId ?? subscription.rendererId,
        sessionId: subscription.sessionId,
        reason: "interrupted",
        message,
      });
    }
    this.sessionsByRendererId.clear();
  }

  private handleServerRequest(request: AppProtocol.JsonRpcRequest): unknown {
    if (!this.options.onServerRequest) {
      throw new Error(`Unsupported desktop server request: ${request.method}`);
    }
    return this.options.onServerRequest(request);
  }

  private handleExit(status: { code: number | null; signal: NodeJS.Signals | null }): void {
    this.bridge = undefined;
    this.initializeResponse = undefined;
    this.subscriptionAccount = undefined;
    this.subscriptionAccountRequest = undefined;
    if (this.closed) {
      return;
    }

    if (status.code === 78) {
      this.versionBlock = new Error("The shared Talos data directory requires a compatible version.");
      this.emitRuntimeState("error", this.versionBlock.message);
      return;
    }
    const message = `app-server exited: code=${status.code ?? "null"} signal=${status.signal ?? "null"}`;
    this.emitRuntimeState("restarting", message);
    const recovery = this.restartAndReplay().finally(() => {
      if (this.reconnecting === recovery) this.reconnecting = undefined;
    });
    this.reconnecting = recovery;
    // Reconnect reports and terminates subscriptions even without an awaiting request.
    void this.reconnecting.catch(() => undefined);
  }

  private async restartAndReplay(): Promise<void> {
    await delay(this.options.restartDelayMs ?? 300);
    if (this.closed) return;
    const bridge = this.ensureBridge();
    const epoch = this.subscriptionEpoch;
    try {
      await this.connect();
      if (this.closed || this.bridge !== bridge) return;
      await this.replaySubscriptions(bridge);
    } catch (error) {
      if (this.closed || this.bridge !== bridge || this.subscriptionEpoch !== epoch) return;
      this.handleError(error);
      throw error;
    }
  }

  private async replaySubscriptions(bridge: AppServerBridge): Promise<void> {
    const epoch = this.subscriptionEpoch;
    const subscriptions = [...this.subscriptions.values()];
    if (!subscriptions.length) return;
    const session = this.initializeResponse?.server_info.auth_enabled
      ? (await bridge.invoke<AppProtocol.AuthSessionReadResponse>("auth/session/read", {})).session
      : null;
    if (this.closed || this.bridge !== bridge || this.subscriptionEpoch !== epoch) return;
    if (subscriptions.some((subscription) => subscription.userId !== (session?.user.user_id ?? null))) {
      throw new TalosApiError({ code: AppProtocol.ErrorCode.Unauthenticated, message: "Sign in with the subscription's account to reconnect.", localization: null });
    }
    if (session) {
      const userId = await this.readSubscriptionAccount(bridge, { actorCredentials: { credential: { type: "existing_session_token", token: session.access_token } } });
      if (this.closed || this.bridge !== bridge || this.subscriptionEpoch !== epoch) return;
      if (userId !== session.user.user_id) throw new TalosApiError({ code: AppProtocol.ErrorCode.Unauthenticated, message: "Sign in with the subscription's account to reconnect.", localization: null });
    }
    for (const subscription of subscriptions) {
      if (subscription.rendererId === null) continue;
      if (this.closed || this.bridge !== bridge || this.subscriptions.get(subscription.sessionId) !== subscription) return;
      subscription.backendId = null;
      const response = await bridge.invoke<AppProtocol.SubscribeTimelineResponse>(
        "event/subscribe",
        {
          sessionId: subscription.sessionId,
          turnId: subscription.turnId,
          sinceEventId: subscription.lastEventId,
          replayLimit: subscription.replayLimit,
          closeWhenIdle: subscription.closeWhenIdle,
          closeOnTerminal: subscription.closeOnTerminal,
        } satisfies AppProtocol.SubscribeTimelineRequest,
        { actorCredentials: session ? { credential: { type: "existing_session_token", token: session.access_token } } : null },
      );
      if (this.closed || this.bridge !== bridge || this.subscriptionEpoch !== epoch) return;
      if (this.subscriptions.get(subscription.sessionId) === subscription) {
        subscription.backendId = response.subscriptionId;
      }
    }
  }

  private async readSubscriptionAccount(
    bridge: AppServerBridge,
    options?: { actorCredentials?: AppProtocol.ActorCredentials | null },
  ): Promise<string> {
    const token = options?.actorCredentials?.credential.token;
    if (token && this.subscriptionAccount?.token === token) return this.subscriptionAccount.userId;
    if (token && this.subscriptionAccountRequest?.token === token) return this.subscriptionAccountRequest.response;
    const epoch = this.subscriptionEpoch;
    const response = (async () => {
      const result = await bridge.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, options);
      if (token && !this.closed && this.bridge === bridge && this.subscriptionEpoch === epoch) {
        this.subscriptionAccount = { token, userId: result.user.user_id };
      }
      return result.user.user_id;
    })();
    const pending = token ? { token, response } : undefined;
    this.subscriptionAccountRequest = pending;
    try { return await response; }
    finally { if (this.subscriptionAccountRequest === pending) this.subscriptionAccountRequest = undefined; }
  }

  private beginSubscription(
    params: AppProtocol.SubscribeTimelineRequest,
    userId: string | null,
  ): SubscriptionReplayState {
    const subscription: SubscriptionReplayState = {
      userId,
      sessionId: params.sessionId,
      turnId: params.turnId ?? null,
      rendererId: null,
      backendId: null,
      replayLimit: params.replayLimit,
      lastEventId: params.sinceEventId,
      closeWhenIdle: params.closeWhenIdle ?? null,
      closeOnTerminal: params.closeOnTerminal ?? null,
    };
    this.subscriptions.set(params.sessionId, subscription);
    return subscription;
  }

  private forgetSubscription(subscriptionId: string): void {
    const sessionId = this.sessionsByRendererId.get(subscriptionId);
    if (!sessionId) {
      return;
    }
    this.sessionsByRendererId.delete(subscriptionId);
    if (this.subscriptions.get(sessionId)?.rendererId !== subscriptionId) return;
    this.subscriptions.delete(sessionId);
  }

  private clearSubscriptions(): void {
    this.subscriptionAccount = undefined;
    this.subscriptionAccountRequest = undefined;
    this.subscriptionEpoch += 1;
    const subscriptions = [...this.subscriptions.values()];
    this.subscriptions.clear();
    this.sessionsByRendererId.clear();
    for (const subscription of subscriptions) {
      if (subscription.rendererId !== null) this.options.onSubscriptionTerminated?.({ subscriptionId: subscription.rendererId, sessionId: subscription.sessionId, reason: "interrupted", message: "The subscription was closed because the desktop account or lifecycle changed." });
    }
  }

  private retainAccountSubscriptions(userId: string | null): void {
    if ([...this.subscriptions.values()].some((subscription) => subscription.userId !== userId)) this.clearSubscriptions();
  }

  private resolveUnsubscribeParams(
    params: AppProtocol.EventUnsubscribeRequest,
  ): AppProtocol.EventUnsubscribeRequest {
    const sessionId = this.sessionsByRendererId.get(params.subscriptionId);
    const currentSubscriptionId = sessionId
      ? this.subscriptions.get(sessionId)?.backendId
      : undefined;
    return {
      subscriptionId: currentSubscriptionId ?? params.subscriptionId,
    };
  }

  private emitRuntimeState(kind: TalosRuntimeState["kind"], message: string | null): void {
    this.publishRuntimeState({ kind, message });
  }

  private publishRuntimeState(state: TalosRuntimeState): void {
    this.runtimeState = state;
    this.options.onRuntimeState?.(state);
  }
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}
