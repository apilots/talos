import { bindPreviewReader } from "./computer-routes/preview";
import { createSwarmClient } from "./swarm";
import {
  GATEWAY_HTTP_ROUTES,
  createAgentHttpRpc,
  createAgentProviderRpc,
  createAgentTeamRpc,
  createAutomationRpc,
  createBuiltinJobRpc,
  createComputerRpc,
  createFileHttpRpc,
  createMessageQueueRpc,
  createPluginRpc,
  createPluginSourceRpc,
  createProjectRpc,
  createSessionHttpRpc,
  createSkillsRpc,
  createTrajectoryRpc,
  type GatewayHttpMethod,
  type GatewayRpcMethodMap,
  type GatewayRpcParams,
} from "./generated/gateway-client";
import type * as AppProtocol from "./generated/app-protocol";
import { createTrajectoryClient } from "./trajectory";
import { listAllComputersAgents, type ListAllComputersAgentsOptions } from "./all-computers-agents";
import {
  readLocalComputer, listAllComputersProjects,
  listAllComputersSessions,
  type ListAllComputersProjectsOptions,
  type ListAllComputersSessionsOptions,
} from "./all-computers-resources";
import { createFilePreviewClient } from "./file-preview";
import { decodeFileContent } from "./file-content";
import {
  combineAbortSignals,
  negotiateComputerRoutes,
  parsePilotRouteOperation,
  restrictedSessionRead,
  RouteSelectionError,
  type ComputerConnectionRegistry,
} from "./computer-routes";
import type { DesktopStreamAdapter, FileUploadOptions, HttpAdapter, HttpMethod, HttpRequestOptions, StreamAdapter } from "./adapters";
import { parseTalosJson, parseTimelineEvent, TalosApiError, TalosHttpError } from "./adapters";
import type { FileDownloadResponse, FileUploadData } from "./types";

interface RequestControlOptions {
  signal?: AbortSignal;
}

export interface SessionEventStreamOptions {
  persistent?: boolean;
  /** Override terminal handling independently of idle closure and Turn selection. */
  closeOnTerminal?: boolean;
  turnId?: string;
  onOpen?: () => void;
  onCompleted?: () => void;
  onAutomationChanged?: (notification: AppProtocol.AutomationChangedNotification) => void;
  onMessageQueueChanged?: (notification: AppProtocol.MessageQueueChangedNotification) => void;
  onActiveTurnChanged?: (notification: AppProtocol.SessionActiveTurnChangedNotification) => void;
}

export class TalosStreamTerminatedError extends Error {
  public readonly reason: AppProtocol.SubscriptionTerminatedEvent["reason"];
  public readonly responseMessage: string;
  public readonly error: AppProtocol.SubscriptionTerminatedEvent["error"];

  constructor(event: AppProtocol.SubscriptionTerminatedEvent) {
    super(event.message);
    this.name = "TalosStreamTerminatedError";
    this.reason = event.reason;
    this.responseMessage = event.message;
    this.error = event.error;
  }
}

export interface TalosClientOptions {
  capabilities?: AppProtocol.ServerCapabilities;
  /** Opt-in feat-075 ComputerConnectionRegistry for negotiated Direct / Tunnel / Native routing. */
  computerRoutes?: ComputerConnectionRegistry;
}

export interface ConnectionDevice {
  deviceKeyId: string;
  current: boolean;
  /** Unix timestamps in seconds. */
  createdAt: number;
  revokedAt: number | null;
}

export interface GatewayHealth {
  status: string;
  service: string;
  timestamp: string;
  auth_enabled: boolean;
  cloud_auth_url: string | null;
}

type DispatchMethod = Extract<keyof GatewayRpcMethodMap, `swarm/${string}`>;

export class TalosClient {
  private streamLifetime = new AbortController();
  private cachedCapabilities?: AppProtocol.ServerCapabilities;
  private capabilitiesInFlight?: Promise<AppProtocol.ServerCapabilities | null>;
  readonly computerRoutes?: ComputerConnectionRegistry;

  constructor(
    private readonly http: HttpAdapter,
    private readonly streamAdapter: StreamAdapter,
    private readonly baseUrl: string,
    private readonly desktopStream?: DesktopStreamAdapter,
    private readonly computerId?: string,
    private readonly routeRoot?: TalosClient,
    private readonly options?: TalosClientOptions,
  ) {
    this.cachedCapabilities = options?.capabilities;
    this.computerRoutes = options?.computerRoutes;
  }

  /** Scope every product request and stream to the authoritative Server route. */
  forComputer = (computerId: string): TalosClient => {
    if (!computerId.trim() || computerId.length > 128) throw new Error("Invalid Computer identity.");
    if (this.routeRoot) return this.routeRoot.forComputer(computerId);
    const headers = (value?: Record<string, string>) => ({ ...value, "x-talos-computer": computerId });
    const registry = this.computerRoutes;
    if (!registry) {
      return new TalosClient({
        request: (url, options) => this.http.request(url, { ...options, headers: headers(options?.headers) }),
      }, {
        stream: (url, options, onMessage, onError) => this.streamAdapter.stream(
          url, { ...options, headers: headers(options.headers) }, onMessage, onError,
        ),
      }, this.baseUrl, this.desktopStream, computerId, this, this.options);
    }

    const routedHttp: HttpAdapter = {
      request: async <T>(url: string, options?: HttpRequestOptions): Promise<T> => {
        const manager = registry.forComputer(computerId);
        const parsed = new URL(url);
        const read = restrictedSessionRead(options?.method ?? "GET", parsed, options?.body);
        const scope = read ?? {
          sessionId: "@computer", operation: "computerRequest" as const, path: parsed.pathname + parsed.search,
        };
        const binding = await manager.selectRoute(scope.sessionId, scope.operation, options?.signal);
        const scopedSignal = combineAbortSignals([binding.scopeSignal, options?.signal]);
        const scopedOptions = { ...options, signal: scopedSignal };
        const deliver = (result: T) => {
          binding.assertActive();
          if (options?.method === "POST" && parsed.pathname === "/v1/file-previews" &&
              (binding.kind !== "native" || binding.signNativeRequest)) {
            bindPreviewReader(result, this.url("/v1/file-previews/resources"), routedHttp);
          }
          return result;
        };
        if (binding.kind === "direct" || binding.kind === "tunnel") {
          try {
            const result = await registry.config.alternateTransport.request<T>(
              binding.origin!,
              scope.path,
              binding.session!,
              {
                computerId,
                routeId: binding.routeId!,
                routeKind: binding.kind,
                operation: scope.operation,
                targetSessionId: scope.sessionId,
                signRequestProof: binding.signRequestProof!,
                assertActive: binding.assertActive,
                scopeSignal: binding.scopeSignal,
              },
              read ? { method: "GET", signal: scopedSignal } : scopedOptions,
            );
            if (
              typeof Response !== "undefined" &&
              result instanceof Response &&
              (result.status === 401 || result.status === 403 || result.status === 409 || result.status === 410)
            ) {
              manager.evictSession(binding.session!.routeSessionId, scope.sessionId);
            }
            return deliver(result);
          } catch (error) {
            if (shouldEvictAlternateSession(error)) {
              manager.evictSession(binding.session!.routeSessionId, scope.sessionId);
            }
            throw error;
          }
        }
        const result = await this.http.request<T>(url, {
          ...scopedOptions,
          signNativeRequest: binding.signNativeRequest,
          headers: headers({ ...options?.headers, ...binding.nativeHeaders }),
        });
        return deliver(result);
      },
    };

    const routedStream: StreamAdapter = {
      stream: async (url, options, onMessage, onError) => {
        const manager = registry.forComputer(computerId);
        const parsed = new URL(url);
        const pilot = parsePilotRouteOperation(options.method ?? "GET", parsed.pathname);
        if (pilot?.operation !== "sessionEventsSubscribe") {
          throw new RouteSelectionError("operationNotAllowed", "Unsupported event stream target.");
        }
        const binding = await manager.selectRoute(pilot.sessionId, pilot.operation, options.signal);
        const scopedSignal = combineAbortSignals([binding.scopeSignal, options.signal]);
        const fencedOnMessage = (data: string, event?: string) => {
          if (scopedSignal.aborted) return;
          binding.assertActive();
          onMessage(data, event);
        };
        if (binding.kind === "direct" || binding.kind === "tunnel") {
          try {
            await registry.config.alternateTransport.stream(
              binding.origin!,
              `${parsed.pathname}${parsed.search}`,
              binding.session!,
              {
                computerId,
                routeId: binding.routeId!,
                routeKind: binding.kind,
                operation: pilot.operation,
                targetSessionId: pilot.sessionId,
                signRequestProof: binding.signRequestProof!,
                assertActive: binding.assertActive,
                scopeSignal: binding.scopeSignal,
              },
              { ...options, signal: scopedSignal },
              fencedOnMessage,
              onError,
            );
            if (!options.signal?.aborted) {
              binding.assertActive();
            }
            return;
          } catch (error) {
            if (shouldEvictAlternateSession(error)) {
              manager.evictSession(binding.session!.routeSessionId, pilot.sessionId);
            }
            throw error;
          }
        }
        await this.streamAdapter.stream(
          url,
          { ...options, signal: scopedSignal, signNativeRequest: binding.signNativeRequest, headers: headers({ ...options.headers, ...binding.nativeHeaders }) },
          fencedOnMessage,
          onError,
        );
        if (!options.signal?.aborted) {
          binding.assertActive();
        }
      },
    };

    return new TalosClient(
      routedHttp,
      routedStream,
      this.baseUrl,
      this.desktopStream,
      computerId,
      this,
      this.options,
    );
  };

  private async hasComputerDirectory(): Promise<boolean> {
    const root = this.routeRoot ?? this;
    if (root.computerRoutes) {
      const mode = await root.computerRoutes.ensureNegotiated();
      return mode.mode === "routeAware";
    }
    let caps: AppProtocol.ServerCapabilities | null;
    if (root.cachedCapabilities !== undefined) {
      caps = root.cachedCapabilities;
    } else {
      if (!root.capabilitiesInFlight) {
        root.capabilitiesInFlight = root.capabilities.read()
          .catch(() => null)
          .finally(() => {
            root.capabilitiesInFlight = undefined;
          });
      }
      caps = await root.capabilitiesInFlight;
    }
    if (!caps || (!caps.relay && caps.computerRoutes == null)) return false;
    return negotiateComputerRoutes(caps.relay, caps.computerRoutes).mode === "routeAware";
  }

  private url(path: string): string {
    return `${this.baseUrl.replace(/\/$/, "")}${path}`;
  }

  private withComputer<T extends object>(request: T, injectNodeId = true): T {
    if (!this.computerId) return request;
    const { nodeId, computerId, agentRef } = request as {
      nodeId?: string | null;
      computerId?: string;
      agentRef?: AppProtocol.AgentRef;
    };
    for (const target of [nodeId, computerId, agentRef?.nodeId]) {
      if (target != null && target !== this.computerId) {
        throw new Error("Request target differs from the selected Computer.");
      }
    }
    return injectNodeId ? { ...request, nodeId: this.computerId } : request;
  }

  private urlWithQuery<T extends object>(path: string, query?: T) {
    if (!query) {
      return this.url(path);
    }
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(query)) {
      if (value !== undefined && value !== null) {
        params.set(key, String(value));
      }
    }
    const serialized = params.toString();
    return serialized ? `${this.url(path)}?${serialized}` : this.url(path);
  }

  private httpRequest<TRes>(method: HttpMethod, url: string, signal?: AbortSignal): Promise<TRes> {
    if (method === "GET") {
      return signal ? this.http.request<TRes>(url, { signal }) : this.http.request<TRes>(url);
    }
    return this.http.request<TRes>(url, signal ? { method, signal } : { method });
  }

  private getJson<TRes>(path: string, signal?: AbortSignal): Promise<TRes> {
    return this.httpRequest("GET", this.url(path), signal);
  }

  private getQueryJson<TRes, TQuery extends object>(
    path: string,
    query?: TQuery,
    signal?: AbortSignal,
  ): Promise<TRes> {
    return this.httpRequest("GET", this.urlWithQuery(path, query), signal);
  }

  private jsonRequest<TRes>(
    method: HttpMethod,
    path: string,
    body?: unknown,
    signal?: AbortSignal,
  ): Promise<TRes> {
    const options: HttpRequestOptions = { method };
    if (body !== undefined) options.body = JSON.stringify(body);
    if (signal) options.signal = signal;
    return this.http.request<TRes>(this.url(path), options);
  }

  private readonly httpCall = <M extends GatewayHttpMethod>(
    method: M,
    params: GatewayRpcParams<M>,
    signal?: AbortSignal,
  ): Promise<GatewayRpcMethodMap[M]["result"]> => {
    const [verb, template, mode, scope = "none"] = GATEWAY_HTTP_ROUTES[method];
    const client = scope === "root" ? (this.routeRoot ?? this) : this;
    const payload = client.withComputer((params ?? {}) as Record<string, unknown>, scope === "computer");
    const pathKeys = new Set<string>();
    const path = template.replace(/\{([^}]+)\}/g, (_match, expr: string) => {
      const parts = expr.split(".");
      pathKeys.add(parts[0]);
      let current: unknown = payload;
      for (const part of parts) current = (current as Record<string, unknown>)[part];
      return encodeURIComponent(String(current));
    });
    const stripPath = () => Object.fromEntries(
      Object.entries(payload).filter(([key]) => !pathKeys.has(key)),
    );

    if (mode === "none") {
      return client.httpRequest(verb, client.url(path), signal);
    }
    if (mode === "query" || mode === "queryRest") {
      return client.httpRequest(verb, client.urlWithQuery(path, mode === "queryRest" ? stripPath() : payload), signal);
    }
    const body = mode === "jsonRest" ? stripPath() : payload;
    return client.jsonRequest(verb, path, body, signal);
  };

  trajectory = createTrajectoryClient({
    ...createTrajectoryRpc(this.httpCall),
    readTurn: (request: AppProtocol.TrajectoryReadTurnRequest, signal?: AbortSignal) =>
      this.httpCall("trajectory/readTurn", request, signal),
    readRequest: (request: AppProtocol.TrajectoryReadModelRequestRequest, signal?: AbortSignal) =>
      this.httpCall("trajectory/readRequest", request, signal),
    readTool: (request: AppProtocol.TrajectoryReadToolRequest, signal?: AbortSignal) =>
      this.httpCall("trajectory/readTool", request, signal),
    readPayload: (request: AppProtocol.TrajectoryReadPayloadRequest, signal?: AbortSignal) =>
      this.httpCall("trajectory/readPayload", request, signal),
  });

  health = (signal?: AbortSignal): Promise<GatewayHealth> =>
    (this.routeRoot ?? this).http.request(this.url("/health"), {
      responseType: "json", anonymous: true, cache: "no-store", signal,
    });

  capabilities = {
    read: async (): Promise<AppProtocol.ServerCapabilities> => {
      const root = this.routeRoot ?? this;
      const caps = await root.getJson<AppProtocol.ServerCapabilities>("/v1/capabilities");
      root.cachedCapabilities = caps;
      return caps;
    },
  };

  /** Account management always uses Control, including calls from a scoped client. */
  connections = {
    listDevices: (signal?: AbortSignal) => {
      const root = this.routeRoot ?? this;
      return root.http.request<{ devices: ConnectionDevice[] }>(root.url("/v1/connections/devices"), {
        method: "GET", cache: "no-store", signal,
      });
    },
    revokeDevice: async (deviceKeyId: string, signal?: AbortSignal) => {
      if (!/^ed25519-pub:[A-Za-z0-9_-]{43}$/.test(deviceKeyId)) throw new Error("Invalid device key ID.");
      const root = this.routeRoot ?? this;
      const url = root.url(`/v1/connections/devices/${encodeURIComponent(deviceKeyId)}`);
      const result = await root.http.request<{ revoked: true }>(url, { method: "DELETE", signal });
      if (result.revoked && root.computerRoutes) {
        const currentDeviceKeyId = root.computerRoutes.config.deviceProof.getDeviceKeyId();
        if (!currentDeviceKeyId || currentDeviceKeyId === deviceKeyId) {
          root.computerRoutes.invalidateAuth();
        }
      }
      return result;
    },
  };

  private loginRequest<T>(method: "GET" | "POST", path: string, request: object): Promise<T> {
    const url = method === "GET" ? this.urlWithQuery(path, request) : this.url(path);
    return (this.routeRoot ?? this).http.request<T>(url, {
      method, anonymous: true, body: method === "POST" ? JSON.stringify(request) : undefined,
    });
  }

  auth = {
    login: {
      start: (request: AppProtocol.CloudLoginStartRequest): Promise<AppProtocol.CloudLoginStartResponse> =>
        this.loginRequest("POST", "/v1/auth/login/start", request),
      status: (request: AppProtocol.CloudLoginStatusRequest): Promise<AppProtocol.CloudLoginStatusResponse> =>
        this.loginRequest("GET", "/v1/auth/login/status", request),
      cancel: (request: AppProtocol.CloudLoginCancelRequest): Promise<AppProtocol.CloudLoginCancelResponse> =>
        this.loginRequest("POST", "/v1/auth/login/cancel", request),
    },
    mcpOauthCallbackUrl: (query: { state: string; iss?: string } & ({ code: string } | { error: string })) =>
      this.urlWithQuery("/v1/mcp/oauth/callback", query),
    logout: async (): Promise<void> => {
      const root = this.routeRoot ?? this;
      root.streamLifetime.abort();
      root.streamLifetime = new AbortController();
      root.computerRoutes?.invalidateAuth();
      await this.httpCall("auth/logout", {});
    },
  };

  user = {
    current: () => this.httpCall("user/current", {}),
  };

  profile = {
    read: (request: import("./generated/app-protocol").ProfileReadRequest = {}) => this.httpCall("profile/read", request),
  };

  llm = {
    get: (target: { nodeId?: string } = {}): Promise<AppProtocol.ConfigResponse> =>
      this.getQueryJson("/v1/llm", this.withComputer(target)),
    update: (config: AppProtocol.LlmConfig, target: { nodeId?: string } = {}): Promise<AppProtocol.ConfigResponse> =>
      this.http.request<AppProtocol.ConfigResponse>(this.urlWithQuery("/v1/llm", this.withComputer(target)), {
        method: "PUT",
        body: JSON.stringify(config),
      }),
  };

  config = {
    reload: (target: { nodeId?: string } = {}) => this.httpCall("config/reload", target),
    get: (path: AppProtocol.ConfigPath = "llm", target: { nodeId?: string } = {}): Promise<AppProtocol.ConfigResponse> =>
      this.getQueryJson(`/v1/config/${path}`, this.withComputer(target)),
    update: (value: AppProtocol.ConfigValue, target: { nodeId?: string } = {}): Promise<AppProtocol.ConfigResponse> =>
      this.http.request<AppProtocol.ConfigResponse>(this.urlWithQuery("/v1/config", this.withComputer(target)), {
        method: "PUT",
        body: JSON.stringify(value),
      }),
  };

  models = {
    list: (request: AppProtocol.ModelListRequest = {}) => this.httpCall("model/list", request),
  };

  skills = createSkillsRpc(this.httpCall);

  desktop = {
    open: (request: AppProtocol.DesktopOpenRequest) => this.httpCall("desktop/open", request),
    connect: (grant: AppProtocol.DesktopViewGrant): WebSocket => {
      if (!this.desktopStream) throw new Error("Desktop media adapter is unavailable.");
      return this.desktopStream.connect(grant);
    },
  };

  browser = {
    operate: (request: AppProtocol.BrowserRequest) => this.httpCall("browser/operate", request),
  };

  mcp = {
    import: (request: AppProtocol.McpServerImportRequest) => this.httpCall("mcp/server/import", request),
    startAuthentication: (request: AppProtocol.McpAuthenticationStartRequest) =>
      this.httpCall("mcp/server/auth/start", request),
    readAuthentication: (request: AppProtocol.McpAuthenticationReadRequest) =>
      this.httpCall("mcp/server/auth/read", request),
    updateCredentials: (request: AppProtocol.McpCredentialsUpdateRequest) =>
      this.httpCall("mcp/server/credentials/update", request),
    list: (request: AppProtocol.McpServerListRequest = {}) => this.httpCall("mcp/server/list", request),
  };

  plugin = {
    ...createPluginRpc(this.httpCall),
    sources: createPluginSourceRpc(this.httpCall),
  };

  private readonly sessionRpc = createSessionHttpRpc(this.httpCall);

  sessions = {
    ...this.sessionRpc,
    list: async (query?: AppProtocol.SessionListRequest, signal?: AbortSignal): Promise<AppProtocol.SessionListResponse> => {
      // Agent identities are local to one Computer. Only aggregate ordinary Sessions.
      const ordinary = query?.boundAgentId == null && (query?.kind ?? "standard") === "standard";
      if (ordinary && !query?.nodeId && !this.computerId && await this.hasComputerDirectory()) {
        const result = await this.sessions.listAllComputers({
          pinned: query?.pinned,
          withoutProject: query?.withoutProject,
          cursor: query?.after,
          providerKind: query?.providerKind ?? null,
          projectId: query?.projectId ?? null,
          limit: query?.limit ?? null,
          offset: query?.offset ?? null,
          signal,
        });
        return { sessions: result.items.map((entry) => entry.item), ...(result.nextCursor ? { nextCursor: result.nextCursor } : {}) };
      }
      return this.httpCall("session/list", query ?? {}, signal);
    },
    listAllComputers: (options: ListAllComputersSessionsOptions = {}) => {
      const root = this.routeRoot ?? this;
      return listAllComputersSessions({
        listComputers: root.computers.list,
        listComputerSessions: (computerId, request, signal) =>
          root.forComputer(computerId).sessions.list(request, signal),
      }, options);
    },
    get: (request: AppProtocol.SessionGetRequest): Promise<AppProtocol.SessionGetResponse> =>
      this.httpCall("session/get", request),
    getById: (sessionId: string): Promise<AppProtocol.SessionGetResponse> =>
      this.sessions.get({ sessionId }),
    close: async (request: AppProtocol.SessionCloseRequest): Promise<AppProtocol.SessionCloseResponse> => {
      const response = await this.sessionRpc.close(request);
      if (!response.success) throw new Error("Session close did not succeed.");
      return response;
    },
    closeById: (sessionId: string): Promise<AppProtocol.SessionCloseResponse> =>
      this.sessions.close({ sessionId }),
    delete: async (request: AppProtocol.SessionDeleteRequest): Promise<AppProtocol.SessionDeleteResponse> => {
      const response = await this.sessionRpc.delete(request);
      if (!response.success) throw new Error("Session delete did not succeed.");
      return response;
    },
    deleteById: (sessionId: string): Promise<AppProtocol.SessionDeleteResponse> =>
      this.sessions.delete({ sessionId }),
    cancel: (request: AppProtocol.InterruptTurnRequest) =>
      this.httpCall("turn/interrupt", request),
    cancelById: (sessionId: string, turnId: string) =>
      this.sessions.cancel({ identity: { sessionId, turnId } }),
    compactById: (sessionId: string) => this.sessions.compact({ sessionId }),
    clearById: (sessionId: string) => this.sessions.clear({ sessionId }),
    activeTurn: this.sessionRpc.active_turn,
    activeTurnById: (sessionId: string) => this.sessions.activeTurn({ sessionId }),
    activity: ({ sessionId, action }: AppProtocol.SessionActivityParams) =>
      this.jsonRequest<AppProtocol.SessionActivityResponse>(
        "POST",
        `/v1/sessions/${encodeURIComponent(sessionId)}/activity`,
        action,
      ),
    historyById: (sessionId: string) =>
      this.sessions.history({ sessionId, cursor: null, limit: null }),
    recoverTimeline: (request: AppProtocol.RecoverTimelineRequest): Promise<AppProtocol.RecoverTimelineResponse> =>
      this.getQueryJson(`/v1/sessions/${request.sessionId}/timeline/recovery`, {
        after_event_id: request.afterEventId ?? undefined,
        limit: request.replayLimit ?? undefined,
      }),
    recoverTimelineById: (
      sessionId: string,
      afterEventId?: string,
      replayLimit?: number,
    ): Promise<AppProtocol.RecoverTimelineResponse> =>
      this.sessions.recoverTimeline({
        sessionId,
        afterEventId: afterEventId ?? null,
        replayLimit: replayLimit ?? null,
      }),
  };

  agentProviders = createAgentProviderRpc(this.httpCall);

  agentTeams = createAgentTeamRpc(this.httpCall);

  agents = {
    ...createAgentHttpRpc(this.httpCall),
    list: async (request: AppProtocol.AgentListRequest = {}, signal?: AbortSignal): Promise<AppProtocol.AgentListResponse> => {
      if (!request.nodeId && !request.agentId && !this.computerId && await this.hasComputerDirectory()) {
        const result = await this.agents.listAllComputers({
          query: request.query,
          cursor: request.cursor ?? undefined,
          limit: request.limit ?? undefined,
          signal,
        });
        return {
          data: result.items.map((entry) => entry.item),
          nextCursor: result.nextCursor ?? null,
        };
      }
      return this.httpCall("agent/list", request, signal);
    },
    listAllComputers: (options: ListAllComputersAgentsOptions = {}) => {
      const root = this.routeRoot ?? this;
      return listAllComputersAgents({
        listComputers: root.computers.list,
        listComputerAgents: (computerId, request, signal) =>
          root.forComputer(computerId).agents.list(request, signal),
      }, options);
    },
    read: ({ agentRef }: AppProtocol.AgentReadRequest): Promise<AppProtocol.AgentInfo> =>
      this.getQueryJson(`/v1/agents/${encodeURIComponent(agentRef.agentId)}`, this.withComputer({ nodeId: agentRef.nodeId })),
  };

  computers = {
    ...createComputerRpc(this.httpCall),
    list: (request: AppProtocol.ComputerListRequest = {}, signal?: AbortSignal) =>
      this.httpCall("computer/list", request, signal),
    read: (request: GatewayRpcMethodMap["computer/read"]["params"], signal?: AbortSignal): Promise<AppProtocol.NodeInfo> =>
      request.nodeId === "local" ? readLocalComputer(this.computers.list, signal) : this.httpCall("computer/read", request, signal),
  };

  private readonly projectRpc = createProjectRpc(this.httpCall);

  projects = {
    ...this.projectRpc,
    list: async (request: AppProtocol.ProjectListRequest = {}, signal?: AbortSignal): Promise<AppProtocol.ProjectListResponse> => {
      if (!request.nodeId && !this.computerId && await this.hasComputerDirectory()) {
        const result = await this.projects.listAllComputers({ signal });
        return { projects: result.items.map((entry) => entry.item) };
      }
      return this.httpCall("project/list", request, signal);
    },
    listAllComputers: (options: ListAllComputersProjectsOptions = {}) => {
      const root = this.routeRoot ?? this;
      return listAllComputersProjects({
        listComputers: root.computers.list,
        listComputerProjects: (computerId, request, signal) =>
          root.forComputer(computerId).projects.list(request, signal),
      }, options);
    },
    get: this.projectRpc.read,
    getById: (projectId: string) => this.projects.get({ project_id: projectId }),
    patchById: (projectId: string, patch: AppProtocol.ProjectPatch): Promise<AppProtocol.ProjectPatchResponse> =>
      this.projects.patch({ project_id: projectId, name: patch.name }),
    deleteById: (projectId: string) => this.projects.delete({ project_id: projectId }),
  };

  files = {
    ...createFileHttpRpc(this.httpCall),
    preview: createFilePreviewClient(
      {
        prepare: (request: AppProtocol.FilePreviewPrepareRequest) =>
          this.http.request<AppProtocol.FilePreviewDescriptor>(this.url("/v1/file-previews"), {
            method: "POST",
            body: JSON.stringify({
              ...request,
              source: request.source.kind === "file" ? this.withComputer(request.source) : request.source,
            }),
          }),
        read: (request: AppProtocol.FilePreviewReadRequest, signal?: AbortSignal) =>
          this.http.request<AppProtocol.FilePreviewContent>(this.url("/v1/file-previews/read"), {
            method: "POST",
            body: JSON.stringify(request),
            signal,
          }),
        close: (request: AppProtocol.FilePreviewCloseRequest, signal?: AbortSignal) =>
          this.http.request<AppProtocol.FilePreviewCloseResponse>(this.url("/v1/file-previews/close"), {
            method: "POST",
            body: JSON.stringify(request),
            signal,
          }),
      },
      (preview, path) => `${preview.resourceBaseUrl ?? this.url(`/v1/file-previews/resources/${encodeURIComponent(preview.previewId)}/`)}${path.split("/").map(encodeURIComponent).join("/")}`,
      (parts, offset, end, signal) => {
        // Never forward Server credentials to a descriptor-provided media origin.
        const path = parts.map(encodeURIComponent).join("/");
        return this.http.request<Uint8Array>(this.url(`/v1/file-previews/resources/${path}`), {
          headers: { Range: `bytes=${offset}-${end}` },
          responseType: "partialBytes",
          signal,
        });
      },
    ),

    upload: (
      request: AppProtocol.FileUploadRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<AppProtocol.FileUploadResponse> =>
      this.http.request<AppProtocol.FileUploadResponse>(this.url("/v1/files"), {
        method: "POST",
        body: createMultipartUploadForm(request, data),
        signal: options.signal,
        onUploadProgress: options.onProgress,
      }),
    list: (request: AppProtocol.FileListRequest = {}): Promise<AppProtocol.FileListResponse> => {
      const query = new URLSearchParams();
      if (request.attachmentsOnly) query.set("attachmentsOnly", "true");
      if (request.sessionId !== undefined) query.set("sessionId", request.sessionId);
      if (request.cursor !== undefined) query.set("cursor", request.cursor);
      if (request.limit !== undefined) query.set("limit", String(request.limit));
      if (request.scope?.type === "personal") {
        query.set("scope", "personal");
      } else if (request.scope?.type === "project") {
        query.set("scope", "project");
        query.set("projectId", request.scope.projectId);
      }
      for (const tag of request.tags ?? []) query.append("tag", tag);
      const serialized = query.toString();
      return this.http.request<AppProtocol.FileListResponse>(
        this.url(`/v1/files${serialized ? `?${serialized}` : ""}`),
      );
    },
    content: (request: AppProtocol.FileReadRequest): Promise<FileDownloadResponse> =>
      this.getJson<AppProtocol.FileContentResponse>(`/v1/files/${encodeURIComponent(request.fileId)}/content`).then(decodeFileContent),
  };

  appRequest = <M extends DispatchMethod>(
    method: M,
    params: GatewayRpcMethodMap[M]["params"],
  ): Promise<GatewayRpcMethodMap[M]["result"]> =>
    this.jsonRequest("POST", "/v1/app/request", {
      method, params,
    });

  swarm = createSwarmClient(this.appRequest);

  artifacts = {
    publish: (
      request: AppProtocol.ArtifactPublishRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<AppProtocol.ArtifactPublishResponse> =>
      this.http.request<AppProtocol.ArtifactPublishResponse>(this.url("/v1/artifacts"), {
        method: "POST",
        body: createMultipartUploadForm(request, data),
        signal: options.signal,
        onUploadProgress: options.onProgress,
      }),
    list: (
      request: Partial<AppProtocol.ArtifactListRequest> = {},
      options?: RequestControlOptions,
    ): Promise<AppProtocol.ArtifactListResponse> => {
      const query = new URLSearchParams();
      if (request.fileId != null) query.set("fileId", request.fileId);
      if (request.sessionId != null) query.set("sessionId", request.sessionId);
      if (request.projectId != null) query.set("projectId", request.projectId);
      if (request.withoutProject != null) query.set("withoutProject", String(request.withoutProject));
      if (request.cursor != null) query.set("cursor", request.cursor);
      if (request.limit != null) query.set("limit", String(request.limit));
      const serialized = query.toString();
      return this.httpRequest(
        "GET",
        this.url(`/v1/artifacts${serialized ? `?${serialized}` : ""}`),
        options?.signal,
      );
    },
  };

  fs = {
    gitCheckout: (request: AppProtocol.GitCheckoutRequest) =>
      this.httpCall("git/checkout/read", request),
    gitWorktree: (request: AppProtocol.GitWorktreeRequest) =>
      this.httpCall("git/worktree/manage", request),
    gitWorktreeInventoryList: (request: AppProtocol.WorktreeInventoryListRequest = {}) =>
      this.httpCall("git/worktree/inventory/list", request),
    gitWorktreeInventoryRemove: (request: AppProtocol.WorktreeInventoryRemoveRequest) =>
      this.httpCall("git/worktree/inventory/remove", request),
    directory: {
      read: (query: AppProtocol.FsDirectoryReadRequest = { path: null }) =>
        this.httpCall("fs/directory/read", query),
      create: (body: AppProtocol.FsDirectoryCreateRequest) =>
        this.httpCall("fs/directory/create", body),
    },
  };

  memory = {
    list: (query?: AppProtocol.MemoryFileListRequest) => this.httpCall("memory/file/list", query ?? {}),
    get: (request: AppProtocol.MemoryFileReadRequest) => this.httpCall("memory/file/read", request),
    put: (request: AppProtocol.MemoryFileWriteRequest) => this.httpCall("memory/file/write", request),
    listEntries: (query: AppProtocol.MemoryEntryListRequest = {}, options?: RequestControlOptions) =>
      this.httpCall("memory/entry/list", query, options?.signal),
    search: (query: AppProtocol.MemorySearchRequest, options?: RequestControlOptions) =>
      this.httpCall("memory/search", query, options?.signal),
    getEntry: (request: AppProtocol.MemoryGetRequest) => this.httpCall("memory/get", request),
  };

  workspaceDocs = {
    info: (request: AppProtocol.WorkspaceInfoRequest = {}) => this.httpCall("workspace/info", request),
    list: (request: AppProtocol.WorkspaceDocListRequest = {}) => this.httpCall("workspace/doc/list", request),
    get: (kind: AppProtocol.WorkspaceDocKind, target: AppProtocol.WorkspaceDocListRequest = {}): Promise<AppProtocol.WorkspaceDocReadResponse> =>
      this.getQueryJson(`/v1/workspace/docs/${kind}`, this.withComputer(target)),
    put: (kind: AppProtocol.WorkspaceDocKind, request: AppProtocol.DocUpdateRequest, target: AppProtocol.WorkspaceDocListRequest = {}): Promise<AppProtocol.WorkspaceDocWriteResponse> =>
      this.http.request<AppProtocol.WorkspaceDocWriteResponse>(this.urlWithQuery(`/v1/workspace/docs/${kind}`, this.withComputer(target)), {
        method: "PUT",
        body: JSON.stringify(request),
      }),
  };

  automation = createAutomationRpc(this.httpCall);
  builtinJobs = createBuiltinJobRpc(this.httpCall);
  messageQueue = createMessageQueueRpc(this.httpCall);

  /** Observe from the durable history boundary. Close the subscription by aborting the signal. */
  async observeTimeline(
    sessionId: string,
    onEvent: (event: AppProtocol.TimelineEvent) => void,
    signal: AbortSignal,
    maxRecoveries = 3,
  ): Promise<void> {
    const lifetime = AbortSignal.any([signal, (this.routeRoot ?? this).streamLifetime.signal]);
    if (lifetime.aborted) return;
    const history = await this.sessions.history({ sessionId, sort: "desc", cursor: null, limit: null });
    let cursor = history.lastStableEventId ?? undefined;
    let completed = false;
    let delivering = false;
    const boundary = cursor?.match(/^ev_(\d+)$/);
    let sequence = history.data.reduce((n, turn) => Math.max(n, turn.completedEventSeq), boundary ? Number(boundary[1]) : -1);
    const deliver = (event: AppProtocol.TimelineEvent) => {
      if (lifetime.aborted || event.eventSeq <= sequence || event.eventId === cursor) return;
      delivering = true;
      onEvent(event);
      delivering = false;
      sequence = event.eventSeq;
      cursor = event.eventId;
    };
    for (let attempt = 0; !lifetime.aborted; attempt++) {
      try {
        await this.turns.events(sessionId, cursor, deliver, lifetime, {
          persistent: true,
          onCompleted: () => { completed = true; },
        });
      } catch (error) {
        if (lifetime.aborted) return;
        const interrupted = error instanceof TalosStreamTerminatedError &&
          ["interrupted", "lagged", "slow_consumer"].includes(error.reason) &&
          (!error.error || error.error.code === "serviceUnavailable");
        if (delivering || (!interrupted && !(error instanceof TypeError)) || attempt >= maxRecoveries) throw error;
      }
      if (lifetime.aborted || completed) return;
      if (attempt >= maxRecoveries) throw new Error("Timeline recovery limit reached");
      const pages = new Set(cursor ? [cursor] : []);
      let page = cursor;
      while (!lifetime.aborted) {
        const { replay } = await this.sessions.recoverTimelineById(sessionId, page);
        for (const event of replay.events) deliver(event);
        if (replay.nextCursor == null) {
          cursor = replay.highWaterMarkEventId ?? cursor;
          break;
        }
        if (!replay.nextCursor || pages.has(replay.nextCursor)) throw new Error("Invalid timeline cursor");
        pages.add(replay.nextCursor);
        page = replay.nextCursor;
      }
    }
  }

  /** After a transport interruption, expose the current candidate without resending the write. */
  async startTurnWithReconciliation(request: AppProtocol.StartTurnRequest) {
    const lifetime = (this.routeRoot ?? this).streamLifetime.signal;
    try {
      const admission = await this.turns.start(request);
      if (admission.sessionId !== request.sessionId || !admission.turnId.trim()) {
        throw new Error("Invalid turn admission");
      }
      return { uncertain: false as const, admission };
    } catch (error) {
      if (lifetime.aborted || !(error instanceof TypeError)) throw error;
      const { activeTurn } = await this.sessions.activeTurnById(request.sessionId);
      if (activeTurn && (activeTurn.identity.sessionId !== request.sessionId || !activeTurn.identity.turnId.trim())) {
        throw new Error("Invalid active turn identity");
      }
      return { uncertain: true as const, activeTurn };
    }
  }

  turns = {
    withdrawInput: (request: AppProtocol.WithdrawTurnInputRequest) =>
      this.httpCall("turn/withdrawInput", request),
    input: (request: AppProtocol.SubmitTurnInputRequest): Promise<AppProtocol.SubmitTurnInputResponse> =>
      this.httpCall("turn/input", request),
    start: (request: AppProtocol.StartTurnRequest) =>
      this.turns.startWithIdempotencyKey(request, request.clientRequestId ?? createIdempotencyKey()),
    startWithIdempotencyKey: (
      request: AppProtocol.StartTurnRequest,
      idempotencyKey: string,
    ) =>
      this.http.request<AppProtocol.StartTurnResponse>(this.url("/v1/turns/start"), {
        method: "POST",
        headers: {
          "idempotency-key": idempotencyKey,
        },
        body: JSON.stringify({
          ...this.withComputer(request),
          clientRequestId: idempotencyKey,
        }),
      }),
    retryWithIdempotencyKey: (
      request: AppProtocol.RetryTurnRequest,
      idempotencyKey: string,
    ) =>
      this.http.request<AppProtocol.StartTurnResponse>(this.url("/v1/turns/retry"), {
        method: "POST",
        headers: {
          "idempotency-key": idempotencyKey,
        },
        body: JSON.stringify(request),
      }),
    retry: (request: AppProtocol.RetryTurnRequest) =>
      this.turns.retryWithIdempotencyKey(
        request,
        `retry_${request.clientMessageId}_${request.retryOfMessageId}`,
      ),
    events: (
      sessionId: string,
      afterEventId: string | undefined,
      onEvent: (event: AppProtocol.TimelineEvent) => void,
      signal?: AbortSignal,
      options?: SessionEventStreamOptions,
    ) => {
      const query = new URLSearchParams();
      if (afterEventId) {
        query.set("after_event_id", afterEventId);
      }
      if (options?.turnId) {
        query.set("turn_id", options.turnId);
      }
      if (options?.persistent) {
        query.set("close_when_idle", "false");
      }
      if (options?.closeOnTerminal !== undefined) {
        query.set("close_on_terminal", String(options.closeOnTerminal));
      }
      const serializedQuery = query.toString();
      const lifetime = (this.routeRoot ?? this).streamLifetime.signal;
      const streamSignal = signal ? AbortSignal.any([signal, lifetime]) : lifetime;
      return this.streamAdapter.stream(
        this.url(`/v1/sessions/${sessionId}/events${serializedQuery ? `?${serializedQuery}` : ""}`),
        {
          method: "GET",
          headers: { Accept: "text/event-stream" },
          signal: streamSignal,
          onOpen: options?.onOpen,
        },
        (data, event) => {
          if (streamSignal.aborted || data === "[DONE]") return;
          const payload = parseTalosJson(data);
          if (event === "session/activeTurnChanged") {
            options?.onActiveTurnChanged?.(payload as AppProtocol.SessionActiveTurnChangedNotification);
            return;
          }
          if (event === "automation/changed") {
            options?.onAutomationChanged?.(payload as AppProtocol.AutomationChangedNotification);
            return;
          }
          if (event === "messageQueue/changed") {
            options?.onMessageQueueChanged?.(payload as AppProtocol.MessageQueueChangedNotification);
            return;
          }
          const terminated = normalizeSubscriptionTerminatedEvent(payload);
          if (terminated) {
            if (!terminated.error && (terminated.reason === "completed" ||
                (options?.onCompleted && terminated.reason === "session_deleted"))) {
              options?.onCompleted?.();
              return;
            }
            throw new TalosStreamTerminatedError(terminated);
          }
          onEvent(parseTimelineEvent(payload));
        },
      );
    },
    eventsForTurn: (
      sessionId: string,
      turnId: string,
      onEvent: (event: AppProtocol.TimelineEvent) => void,
      signal?: AbortSignal,
      afterEventId?: string,
    ): Promise<void> => this.observeTurnEvents(sessionId, turnId, onEvent, signal, afterEventId),
    startEvents: async (
      request: AppProtocol.StartTurnRequest,
      onEvent: (event: AppProtocol.TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.start({
        ...request,
        clientRequestId: request.clientRequestId ?? createIdempotencyKey(),
      });
      await this.observeTurnEvents(request.sessionId, ack.turnId, onEvent, signal, undefined, true);
    },
    retryEvents: async (
      request: AppProtocol.RetryTurnRequest,
      onEvent: (event: AppProtocol.TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.retry(request);
      await this.observeTurnEvents(request.sessionId, ack.turnId, onEvent, signal, undefined, true);
    },
  };
  private async observeTurnEvents(
    sessionId: string,
    turnId: string,
    onEvent: (event: AppProtocol.TimelineEvent) => void,
    signal?: AbortSignal,
    afterEventId?: string,
    justAdmitted = false,
  ): Promise<void> {
    const controller = new AbortController();
    let completed = false;
    const abortFromCaller = () => controller.abort();
    if (signal?.aborted) {
      controller.abort();
    } else {
      signal?.addEventListener("abort", abortFromCaller, { once: true });
    }

    try {
      await this.turns.events(
        sessionId,
        afterEventId,
        (record) => {
          if (record.event.data.identity.turnId !== turnId) {
            return;
          }
          onEvent(record);
          if (isTerminalTimelineEvent(record)) {
            completed = true;
            controller.abort();
          }
        },
        controller.signal,
        // Execution admission can precede the first projected event. These
        // ACK-bound streams still close on their exact Turn's terminal event.
        { turnId, persistent: justAdmitted },
      );
    } catch (error) {
      if (!completed) {
        throw error;
      }
    } finally {
      signal?.removeEventListener("abort", abortFromCaller);
    }
  }
}

function createMultipartUploadForm(
  request: { filename: string },
  data: FileUploadData,
): FormData {
  const form = new FormData();
  form.append(
    "metadata",
    new Blob([JSON.stringify(request)], { type: "application/json" }),
  );
  let file: Blob;
  if (data instanceof Blob) {
    file = data;
  } else {
    const bytes = new Uint8Array(data.byteLength);
    bytes.set(data);
    file = new Blob([bytes.buffer]);
  }
  form.append("file", file, request.filename);
  return form;
}

function createIdempotencyKey() {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return `msg_${globalThis.crypto.randomUUID()}`;
  }
  return `msg_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

function normalizeSubscriptionTerminatedEvent(
  value: unknown,
): AppProtocol.SubscriptionTerminatedEvent | null {
  if (!value || typeof value !== "object") return null;
  const candidate = value as Partial<AppProtocol.SubscriptionTerminatedEvent>;
  if (typeof candidate.reason !== "string" || typeof candidate.message !== "string") {
    return null;
  }
  if (
    candidate.reason !== "completed" &&
    candidate.reason !== "interrupted" &&
    candidate.reason !== "server_shutdown" &&
    candidate.reason !== "session_deleted" &&
    candidate.reason !== "lagged" &&
    candidate.reason !== "slow_consumer"
  ) {
    return null;
  }
  return {
    reason: candidate.reason,
    message: candidate.message,
    error: candidate.error,
  };
}

function shouldEvictAlternateSession(error: unknown): boolean {
  if (error instanceof TalosHttpError) {
    return error.status === 401 || error.status === 403 || error.status === 409 || error.status === 410;
  }
  if (error instanceof TalosApiError) {
    return (
      error.code === "unauthenticated" ||
      error.code === "permissionDenied" ||
      error.code === "resourceExpired" ||
      error.code === "conflict"
    );
  }
  if (error instanceof TalosStreamTerminatedError) {
    return (
      error.error?.code === "unauthenticated" ||
      error.error?.code === "permissionDenied" ||
      error.error?.code === "resourceExpired"
    );
  }
  if (error instanceof RouteSelectionError) {
    return (
      error.failureClass === "authorizationFailure" ||
      error.failureClass === "trustFailure" ||
      error.kind === "conflictingRouteMode" ||
      error.kind === "operationNotAllowed"
    );
  }
  return false;
}

function isTerminalTimelineEvent(event: AppProtocol.TimelineEvent): boolean {
  if (event.event.type === "systemNotice") return event.event.data.notice.content.type === "primaryOutcome";
  return (event.event.data.payload.type === "turnCompleted" || event.event.data.payload.type === "turnFailed");
}
