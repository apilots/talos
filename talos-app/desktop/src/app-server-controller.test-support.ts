import { AppProtocol } from "@talos/sdk-core";
import type { AppServerBridge } from "./app-server-controller";

export class FakeBridge implements AppServerBridge {
  connected = false;
  closed = false;
  readonly requests: Array<{ method: AppProtocol.ClientMethod; params: unknown }> = [];
  private notificationHandler?: (notification: AppProtocol.JsonRpcNotification) => void;
  private eventHandler?: (event: AppProtocol.TimelineEvent, subscriptionId: string) => void;
  private subscriptionTerminatedHandler?: (notification: AppProtocol.SubscriptionTerminatedNotification) => void;
  private exitHandler?: (status: { code: number | null; signal: NodeJS.Signals | null }) => void;
  private stderrHandler?: (chunk: string) => void;
  private errorHandler?: (error: Error) => void;

  constructor(private readonly subscriptionPrefix = "sub") {}

  connect(): Promise<AppProtocol.InitializeResponse> {
    this.connected = true;
    return Promise.resolve({
      protocol_version: AppProtocol.PROTOCOL_VERSION,
      server_info: {
        name: "fake",
        version: "0.1.5",
        auth_enabled: false,
        cloud_auth_url: null, capabilities: { relay: true, sessionArtifacts: true, swarm: true },
      },
    });
  }

  close(): Promise<void> {
    this.closed = true;
    return Promise.resolve();
  }

  invoke<T>(method: AppProtocol.ClientMethod, params: unknown): Promise<T> {
    this.requests.push({ method, params });
    if (method === "event/subscribe") {
      const request = params as AppProtocol.SubscribeTimelineRequest;
      return Promise.resolve({
        subscriptionId: `${this.subscriptionPrefix}-${this.requests.length}`,
        sessionId: request.sessionId,
        highWaterMarkEventId: request.sinceEventId,
      } satisfies AppProtocol.SubscribeTimelineResponse as T);
    }
    return Promise.resolve({} as T);
  }

  onNotification(handler: (notification: AppProtocol.JsonRpcNotification) => void): () => void {
    this.notificationHandler = handler;
    return () => { this.notificationHandler = undefined; };
  }

  emitNotification(notification: AppProtocol.JsonRpcNotification): void { this.notificationHandler?.(notification); }

  onEvent(handler: (event: AppProtocol.TimelineEvent, subscriptionId: string) => void): () => void {
    this.eventHandler = handler;
    return () => {
      this.eventHandler = undefined;
    };
  }

  onSubscriptionTerminated(handler: (notification: AppProtocol.SubscriptionTerminatedNotification) => void): () => void {
    this.subscriptionTerminatedHandler = handler;
    return () => {
      this.subscriptionTerminatedHandler = undefined;
    };
  }

  onError(handler: (error: Error) => void): () => void {
    this.errorHandler = handler;
    return () => { this.errorHandler = undefined; };
  }

  onExit(handler: (status: { code: number | null; signal: NodeJS.Signals | null }) => void): () => void {
    this.exitHandler = handler;
    return () => {
      this.exitHandler = undefined;
    };
  }

  onStderr(handler: (chunk: string) => void): () => void {
    this.stderrHandler = handler;
    return () => { this.stderrHandler = undefined; };
  }

  emitStderr(chunk: string) { this.stderrHandler?.(chunk); }

  onServerRequest(): () => void {
    return () => undefined;
  }

  emitEvent(event: AppProtocol.TimelineEvent, subscriptionId?: string): void {
    const index = this.requests.findIndex(request => request.method === "event/subscribe" &&
      (request.params as AppProtocol.SubscribeTimelineRequest).sessionId === event.event.data.identity.sessionId);
    this.eventHandler?.(event, subscriptionId ?? `${this.subscriptionPrefix}-${index + 1}`);
  }

  emitExit(code = 1): void {
    this.exitHandler?.({ code, signal: null });
  }

  emitError(error: Error): void {
    this.errorHandler?.(error);
  }

  emitSubscriptionTerminated(notification: AppProtocol.SubscriptionTerminatedNotification): void {
    this.subscriptionTerminatedHandler?.(notification);
  }
}
