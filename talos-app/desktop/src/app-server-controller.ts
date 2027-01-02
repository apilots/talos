import { AppProtocol, type AppServerRequestOptions, TalosApiError } from "@talos/sdk-core";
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
    options?: AppServerRequestOptions,
  ): Promise<T>;
  onNotification(handler: (notification: AppProtocol.JsonRpcNotification) => void): () => void;
  onEvent(handler: (event: AppProtocol.TimelineEvent, subscriptionId: string) => void): () => void;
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
  onActiveTurnChanged?: (notification: AppProtocol.SubscribedActiveTurnChanged) => void;
  onAutomationChanged?: (notification: AppProtocol.SubscribedAutomationChanged) => void;
  onMessageQueueChanged?: (notification: AppProtocol.SubscribedMessageQueueChanged) => void;
  onEvent?: (event: AppProtocol.TimelineEvent, subscriptionId: string) => void;
  onSubscriptionTerminated?: (notification: AppProtocol.SubscriptionTerminatedNotification) => void;
  onRuntimeState?: (state: TalosRuntimeState) => void;
  onServerRequest?: (request: AppProtocol.JsonRpcRequest) => unknown;
  restartDelayMs?: number;
  /** Enable host enrollment only for the packaged Desktop composition. */
  desktopHost?: boolean;
  onVersionBlock?: (block: VersionBlock) => void;
}

interface SubscriptionReplayState {
  computerId?: string;
  early: Array<{ id: string; deliver: (id: string) => void }>;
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
  private accountLifetime = new AbortController();
  private verifiedAccount?: { token: string; userId: string; signal: AbortSignal };
  private readonly tokenRefreshListeners = new Set<(account: { token: string; userId: string; signal: AbortSignal }) => void>();

  /** Only a verified user/current response can grant access to the main-process signer. */
  get routeAccount() { return this.verifiedAccount; }
  invalidateRouteAccount() { this.clearSubscriptions(); }
  onRouteTokenRefreshed(listener: (account: { token: string; userId: string; signal: AbortSignal }) => void): () => void {
    this.tokenRefreshListeners.add(listener);
    return () => { this.tokenRefreshListeners.delete(listener); };
  }
  private get subscriptionAccount() { return this.verifiedAccount; }
  private set subscriptionAccount(next: { token: string; userId: string } | undefined) {
    if (!next && !this.verifiedAccount) return;
    if (next && this.verifiedAccount?.userId === next.userId) {
      const rotated = this.verifiedAccount.token !== next.token;
      this.verifiedAccount.token = next.token;
      if (rotated) {
        const account = this.verifiedAccount;
        for (const listener of [...this.tokenRefreshListeners]) listener(account);
      }
      return;
    }
    const previous = this.accountLifetime;
    this.accountLifetime = new AbortController();
    this.verifiedAccount = next && { ...next, signal: this.accountLifetime.signal };
    previous.abort();
  }
  private subscriptionAccountRequest?: { token: string; response: Promise<string> };
  private readonly subscriptions = new Set<SubscriptionReplayState>();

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
    options?: AppServerRequestOptions,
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

    const cancelling = method === "event/unsubscribe"
      ? [...this.subscriptions].find(item => item.rendererId === (params as AppProtocol.EventUnsubscribeRequest).subscriptionId)
      : undefined;
    if (cancelling?.computerId !== undefined && options?.computerId !== undefined && cancelling.computerId !== options.computerId) {
      throw new Error("Subscription belongs to a different Computer.");
    }
    const effectiveParams = cancelling ? { subscriptionId: cancelling.backendId } : params;
    if (cancelling?.computerId) options = { ...options, computerId: cancelling.computerId };
    const subscription = method === "event/subscribe" && epoch === this.subscriptionEpoch && this.bridge === bridge && !this.closed
      ? this.beginSubscription(params as AppProtocol.SubscribeTimelineRequest, userId, options?.computerId)
      : undefined;
    if (method === "event/subscribe" && !subscription) throw new Error("Desktop subscription was cancelled.");
    let result: T;
    try {
      result = await bridge.invoke<T>(method, effectiveParams, options);
    } catch (error) {
      if (subscription) this.subscriptions.delete(subscription);
      throw error;
    }
    const current = !this.closed && this.bridge === bridge && epoch === this.subscriptionEpoch;
    if (method === "user/current" && current) {
      const userId = (result as AppProtocol.UserCurrentResponse).user.user_id;
      this.retainAccountSubscriptions(userId);
      const token = options?.actorCredentials?.credential.token;
      if (token) this.subscriptionAccount = { token, userId };
    }
    if (clearingAuth && current) this.clearSubscriptions();
    if (method === "auth/login/status" && current) {
      const login = result as AppProtocol.CloudLoginStatusResponse;
      if (login.status === "authenticated") this.clearSubscriptions();
    }
    if (method === "auth/session/read" && current) {
      this.retainAccountSubscriptions((result as AppProtocol.AuthSessionReadResponse).session?.user.user_id ?? null);
    }
    if (subscription) {
      const id = (result as AppProtocol.SubscribeTimelineResponse).subscriptionId;
      if (!current || !this.subscriptions.has(subscription)) {
        if (!this.closed && this.bridge === bridge) void bridge.invoke("event/unsubscribe", { subscriptionId: id }, options).catch(() => undefined);
        throw new Error("Desktop subscription was cancelled.");
      }
      this.bindSubscription(subscription, id);
    }
    if (cancelling) this.subscriptions.delete(cancelling);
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
        const change = notification.params as AppProtocol.SubscribedActiveTurnChanged;
        this.dispatch(change.sessionId, change.subscriptionId, subscriptionId => this.options.onActiveTurnChanged?.({ ...change, subscriptionId }));
        return;
      }
      if (notification.method === "automation/changed") {
        const change = notification.params as AppProtocol.SubscribedAutomationChanged;
        this.dispatch(change.sessionId, change.subscriptionId, subscriptionId => this.options.onAutomationChanged?.({ ...change, subscriptionId }));
        return;
      }
      if (notification.method === "messageQueue/changed") {
        const change = notification.params as AppProtocol.SubscribedMessageQueueChanged;
        this.dispatch(change.sessionId, change.subscriptionId, subscriptionId => this.options.onMessageQueueChanged?.({ ...change, subscriptionId }));
        return;
      }
      // Computer registration describes cloud reachability, not this local
      // process or its stdio transport. Its failures are reported by the native
      // registration owner; neither failure nor recovery changes runtime health.
    });
    bridge.onEvent((event, id) => {
      if (this.bridge !== bridge) return;
      this.dispatch(event.event.data.identity.sessionId, id, (rendererId, subscription) => {
        subscription.lastEventId = event.eventId;
        this.options.onEvent?.(event, rendererId);
      });
    });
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

  private dispatch(sessionId: string, id: string, deliver: (rendererId: string, subscription: SubscriptionReplayState) => void): void {
    if (!id) return;
    for (const subscription of this.subscriptions) {
      if (subscription.sessionId !== sessionId) continue;
      if (subscription.backendId === null) {
        // Replay may precede its RPC response. Only that response identifies the recipient.
        subscription.early.push({ id, deliver: rendererId => deliver(rendererId, subscription) });
      } else if (subscription.backendId === id && subscription.rendererId !== null) {
        deliver(subscription.rendererId, subscription);
      }
    }
  }

  private bindSubscription(subscription: SubscriptionReplayState, id: string): void {
    subscription.rendererId ??= id;
    subscription.backendId = id;
    for (const pending of subscription.early.splice(0)) {
      if (!this.subscriptions.has(subscription)) break;
      if (pending.id === id) pending.deliver(subscription.rendererId);
    }
  }

  private handleSubscriptionTerminated(notification: AppProtocol.SubscriptionTerminatedNotification): void {
    this.dispatch(notification.sessionId, notification.subscriptionId, (subscriptionId, subscription) => {
      this.subscriptions.delete(subscription);
      this.options.onSubscriptionTerminated?.({ ...notification, subscriptionId });
    });
  }

  private handleError(error: unknown): void {
    console.error("App-server transport failed:", error);
    const message = "The app-server event stream failed. Please reconnect.";
    this.publishRuntimeState({ kind: "error", message, error: error instanceof TalosApiError ? error.apiError : null });
    for (const subscription of [...this.subscriptions]) {
      this.subscriptions.delete(subscription);
      if (subscription.rendererId !== null) this.options.onSubscriptionTerminated?.({
        subscriptionId: subscription.rendererId,
        sessionId: subscription.sessionId,
        reason: "interrupted",
        message,
      });
    }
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
      if (this.closed || this.bridge !== bridge || !this.subscriptions.has(subscription)) return;
      subscription.backendId = null;
      subscription.early.length = 0;
      const options: AppServerRequestOptions = {
        ...(subscription.computerId ? { computerId: subscription.computerId } : {}),
        actorCredentials: session ? { credential: { type: "existing_session_token", token: session.access_token } } : null,
      };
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
        options,
      );
      if (this.closed || this.bridge !== bridge) return;
      if (this.subscriptionEpoch !== epoch || !this.subscriptions.has(subscription)) {
        void bridge.invoke("event/unsubscribe", { subscriptionId: response.subscriptionId }, options).catch(() => undefined);
        return;
      }
      this.bindSubscription(subscription, response.subscriptionId);
    }
  }

  private async readSubscriptionAccount(
    bridge: AppServerBridge,
    options?: AppServerRequestOptions,
  ): Promise<string> {
    const token = options?.actorCredentials?.credential.token;
    if (token && this.subscriptionAccount?.token === token) return this.subscriptionAccount.userId;
    if (token && this.subscriptionAccountRequest?.token === token) return this.subscriptionAccountRequest.response;
    const epoch = this.subscriptionEpoch;
    const response = (async () => {
      const result = await bridge.invoke<AppProtocol.UserCurrentResponse>("user/current", {}, options);
      if (token && !this.closed && this.bridge === bridge && this.subscriptionEpoch === epoch) {
        this.retainAccountSubscriptions(result.user.user_id);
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
    computerId?: string,
  ): SubscriptionReplayState {
    const subscription: SubscriptionReplayState = {
      userId,
      computerId,
      early: [],
      sessionId: params.sessionId,
      turnId: params.turnId ?? null,
      rendererId: null,
      backendId: null,
      replayLimit: params.replayLimit,
      lastEventId: params.sinceEventId,
      closeWhenIdle: params.closeWhenIdle ?? null,
      closeOnTerminal: params.closeOnTerminal ?? null,
    };
    this.subscriptions.add(subscription);
    return subscription;
  }

  private clearSubscriptions(): void {
    this.subscriptionAccount = undefined;
    this.subscriptionAccountRequest = undefined;
    this.subscriptionEpoch += 1;
    const subscriptions = [...this.subscriptions.values()];
    this.subscriptions.clear();
    for (const subscription of subscriptions) {
      if (subscription.rendererId !== null) this.options.onSubscriptionTerminated?.({ subscriptionId: subscription.rendererId, sessionId: subscription.sessionId, reason: "interrupted", message: "The subscription was closed because the desktop account or lifecycle changed." });
    }
  }

  private retainAccountSubscriptions(userId: string | null): void {
    if ((this.verifiedAccount && this.verifiedAccount.userId !== userId) ||
        [...this.subscriptions.values()].some((subscription) => subscription.userId !== userId)) {
      this.clearSubscriptions();
    }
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
