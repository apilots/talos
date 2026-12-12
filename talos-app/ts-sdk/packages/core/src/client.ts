import type * as AutomationProtocol from "./generated/app-protocol";
import { createTrajectoryClient } from "./trajectory";
import type * as TrajectoryAPI from "./generated/app-protocol";
import { createFilePreviewClient } from "./file-preview";
import { decodeFileContent } from "./file-content";
import type { DeleteManagedWorkerRequest, LocalComputerResponse, ManagedWorkerActionRequest, ManagedWorkerResponse } from "./generated/app-protocol";
import type { WorkerRuntimeCandidate, WorkerRuntimeSettingsResponse } from "./generated/app-protocol";
import type { DesktopStreamAdapter, FileUploadOptions, HttpAdapter, StreamAdapter } from "./adapters";
import { decodeManagedWorkerResponse, parseTalosJson, parseTimelineEvent } from "./adapters";
import type {
  BrowserRequest, BrowserSnapshot, DesktopOpenRequest, DesktopViewGrant,  ComputerListRequest,
  ComputerListResponse,
  NodeInfo,
  CreatedNode,
  NodeCredential,
  CreateNodeRequest,
  GetNodeRequest,
  RenameComputerRequest,
  DeleteComputerRequest, DeleteComputerResponse,
  SetComputerStatusRequest,
  RotateCredentialRequest,
  DocUpdateRequest,
  ConfigPath,
  ConfigResponse,
  ConfigValue,
  LlmConfig,
  MemoryFileListRequest,
  MemoryFileListResponse,
  MemoryFileReadRequest,
  MemoryFileReadResponse,
  MemoryFileWriteRequest,
  MemoryFileWriteResponse,
  MemoryGetRequest,
  MemoryGetResponse,
  MemorySearchRequest,
  MemorySearchResponse,
  MessageQueue,
  MessageQueueAddRequest,
  MessageQueueChangedNotification,
  MessageQueueDeleteRequest,
  MessageQueueListRequest,
  MessageQueueReorderRequest,
  MessageQueueStartRequest,
  MessageQueueUpdateRequest,
  ModelListRequest,
  WorkspaceInfoRequest,
  ModelListResponse,
  ProfileReadResponse,
  PluginDisableRequest,
  PluginDisableResponse,
  PluginEnableRequest,
  PluginEnableResponse,
  PluginInstallRequest,
  PluginInstallResponse,
  McpAuthenticationStartRequest, McpAuthenticationStartResponse,
  McpServerImportRequest, McpAuthenticationReadRequest, McpCredentialsUpdateRequest, McpAuthenticationResponse,
  McpServerListRequest,
  McpServerListResponse,
  PluginListRequest,
  PluginListResponse,
  PluginReadRequest,
  PluginReadResponse,
  PluginSearchRequest,
  PluginSearchResponse,
  PluginSourceAddRequest,
  PluginSourceAddResponse,
  PluginSourceListRequest,
  PluginSourceListResponse,
  PluginSourceRefreshRequest,
  PluginSourceRefreshResponse,
  PluginSourceRemoveRequest,
  PluginSourceRemoveResponse,
  PluginUpdateRequest,
  PluginUpdateResponse,
  PluginUninstallRequest,
  PluginUninstallResponse,
  UserCurrentResponse,
  FsDirectoryCreateRequest,
  FsDirectoryCreateResponse,
  FsDirectoryReadRequest,
  FsDirectoryReadResponse,
  FileDeleteRequest,
  FileDeleteResponse,
  FileListRequest,
  FileListResponse,
  FileReadRequest,
  FileReadResponse,
  FileUpdateRequest,
  FileUpdateResponse,
  FileUploadData,
  FileUploadRequest,
  FileUploadResponse,
  ProjectCreateRequest,
  ProjectCreateResponse,
  ProjectDeleteRequest,
  ProjectDeleteResponse,
  ProjectListResponse,
  ProjectListRequest,
  ProjectPatch,
  ProjectPatchRequest,
  ProjectPatchResponse,
  ProjectReadRequest,
  ProjectReadResponse,
  SessionActiveTurnRequest,
  SkillsListRequest,
  SkillsListResponse,
  SkillsReadRequest,
  SkillsReadResponse,
  SkillsRefreshRequest,
  SkillsResolveRequest,
  SkillsResolveResponse,
  SkillsSuggestRequest,
  SkillsSuggestResponse,
  SessionPatchRequest,
  SessionClearRequest,
  SessionForkRequest,
  SessionInfo,
  SessionRebuildViewRequest,
  SessionCompactResponse,
  SessionCompactRequest,
  SessionClearResponse,
  SessionRebuildViewResponse,
  SessionCloseRequest,
  SessionCloseResponse,
  SessionDeleteRequest,
  SessionDeleteResponse,
  SessionActivityParams,
  SessionActivityResponse,
  SessionGetRequest,
  SessionGetResponse,
  SessionActiveTurnResponse,
  SessionActiveTurnChangedNotification,
  SessionSubagentsRequest,
  SessionSubagentsResponse,
  SessionHistoryRequest,
  SessionHistoryResponse,
  SessionListRequest,
  SessionListResponse,
  SessionUpdateResponse,
  SubmitTurnInputRequest,
  SubmitTurnInputResponse,
  InterruptTurnResponse,
  InterruptTurnRequest,
  RetryTurnRequest,
  RecoverTimelineRequest,
  SubscriptionTerminatedEvent,
  StartTurnRequest,
  StartTurnResponse,
  TimelineEvent,
  RecoverTimelineResponse,
  WorkspaceDocKind,
  WorkspaceInfoResponse,
  WorkspaceDocListResponse,
  WorkspaceDocReadResponse,
  WorkspaceDocWriteResponse,
} from "./types";

interface RequestControlOptions {
  signal?: AbortSignal;
}

export interface SessionEventStreamOptions {
  persistent?: boolean;
  onOpen?: () => void;
  onAutomationChanged?: (notification: AutomationProtocol.AutomationChangedNotification) => void;
  onMessageQueueChanged?: (notification: MessageQueueChangedNotification) => void;
  onActiveTurnChanged?: (notification: SessionActiveTurnChangedNotification) => void;
}

export class TalosStreamTerminatedError extends Error {
  public readonly reason: SubscriptionTerminatedEvent["reason"];
  public readonly responseMessage: string;

  constructor(event: SubscriptionTerminatedEvent) {
    super(event.message);
    this.name = "TalosStreamTerminatedError";
    this.reason = event.reason;
    this.responseMessage = event.message;
  }
}

export class TalosClient {
  constructor(
    private readonly http: HttpAdapter,
    private readonly streamAdapter: StreamAdapter,
    private readonly baseUrl: string,
    private readonly desktopStream?: DesktopStreamAdapter,
    private readonly computerId?: string,
    private readonly routeRoot?: TalosClient,
  ) {}

  /** Scope every product request and stream to the authoritative Server route. */
  forComputer = (computerId: string): TalosClient => {
    if (!computerId.trim() || computerId.length > 128) throw new Error("Invalid Computer identity.");
    if (this.routeRoot) return this.routeRoot.forComputer(computerId);
    const headers = (value?: Record<string, string>) => ({ ...value, "x-talos-computer": computerId });
    return new TalosClient({
      request: (url, options) => this.http.request(url, { ...options, headers: headers(options?.headers) }),
    }, {
      stream: (url, options, onMessage, onError) => this.streamAdapter.stream(
        url, { ...options, headers: headers(options.headers) }, onMessage, onError,
      ),
    }, this.baseUrl, this.desktopStream, computerId, this);
  };

  private url(path: string): string {
    return `${this.baseUrl.replace(/\/$/, "")}${path}`;
  }

  private withComputer<T extends object>(request: T): T & { nodeId?: string | null } {
    if (!this.computerId) return request;
    return { ...request, nodeId: (request as { nodeId?: string | null }).nodeId ?? this.computerId };
  }

  private urlWithQuery<T extends object>(path: string, query?: T) {
    if (this.computerId && /^(?:\/v1\/(?:llm|models|projects|sessions)$|\/v1\/(?:config|skills|mcp|plugin|fs|memory|workspace)\/|\/v1\/skills$)/.test(path)) {
      query = this.withComputer(query ?? {} as T);
    }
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

  trajectory = createTrajectoryClient({
    capabilities: (): Promise<TrajectoryAPI.TrajectoryCapabilitiesResponse> => this.http.request(this.url("/v1/trajectory/capabilities"), undefined),
    readTurn: (request: TrajectoryAPI.TrajectoryReadTurnRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadTurnResponse> => this.http.request(this.url("/v1/trajectory/turn/read"), { method: "POST", body: JSON.stringify(request), signal }),
    readRequest: (request: TrajectoryAPI.TrajectoryReadModelRequestRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadModelRequestResponse> => this.http.request(this.url("/v1/trajectory/request/read"), { method: "POST", body: JSON.stringify(request), signal }),
    readTool: (request: TrajectoryAPI.TrajectoryReadToolRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadToolResponse> => this.http.request(this.url("/v1/trajectory/tool/read"), { method: "POST", body: JSON.stringify(request), signal }),
    readPayload: (request: TrajectoryAPI.TrajectoryReadPayloadRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadPayloadResponse> => this.http.request(this.url("/v1/trajectory/payload/read"), { method: "POST", body: JSON.stringify(request), signal }),
  });
  capabilities = {
    read: (): Promise<AutomationProtocol.ServerCapabilities> => this.http.request(this.url("/v1/capabilities")),
  };

  auth = {
    logout: async (): Promise<void> => {
      await this.http.request<void>(this.url("/v1/auth/logout"), {
        method: "POST",
      });
    },
  };

  /** Server-owned administration. The selected Computer does not scope these calls. */
  workerRuntime = {
    read: (): Promise<WorkerRuntimeSettingsResponse> =>
      this.http.request(this.url("/v1/worker-runtime")),
    validate: (candidate: WorkerRuntimeCandidate): Promise<null> =>
      this.http.request(this.url("/v1/worker-runtime/validate"), { method: "POST", body: JSON.stringify(candidate) }),
    update: (candidate: WorkerRuntimeCandidate): Promise<WorkerRuntimeSettingsResponse> =>
      this.http.request(this.url("/v1/worker-runtime"), { method: "PUT", body: JSON.stringify(candidate) }),
  };

  user = {
    current: async (): Promise<UserCurrentResponse> => {
      return this.http.request<UserCurrentResponse>(this.url("/v1/user"));
    },
  };

  profile = {
    read: (): Promise<ProfileReadResponse> =>
      this.http.request<ProfileReadResponse>(this.url("/v1/profile")),
  };

  llm = {
    get: (target: { nodeId?: string } = {}): Promise<ConfigResponse> => {
      return this.http.request<ConfigResponse>(this.urlWithQuery("/v1/llm", target));
    },
    update: (config: LlmConfig, target: { nodeId?: string } = {}): Promise<ConfigResponse> => {
      return this.http.request<ConfigResponse>(this.urlWithQuery("/v1/llm", target), {
        method: "PUT",
        body: JSON.stringify(config),
      });
    },
  };

  config = {
    reload: (target: { nodeId?: string } = {}): Promise<import("./types").ConfigReloadResponse> => this.http.request(this.urlWithQuery("/v1/config/reload", target), { method: "POST" }),
    get: (path: ConfigPath = "llm", target: { nodeId?: string } = {}): Promise<ConfigResponse> => {
      return this.http.request<ConfigResponse>(this.urlWithQuery(`/v1/config/${path}`, target));
    },
    update: (value: ConfigValue, target: { nodeId?: string } = {}): Promise<ConfigResponse> => {
      return this.http.request<ConfigResponse>(this.urlWithQuery("/v1/config", target), {
        method: "PUT",
        body: JSON.stringify(value),
      });
    },
  };

  models = {
    list: (request: ModelListRequest = {}): Promise<ModelListResponse> =>
      this.http.request<ModelListResponse>(this.urlWithQuery("/v1/models", request)),
  };

  skills = {
    list: (query?: SkillsListRequest): Promise<SkillsListResponse> =>
      this.http.request<SkillsListResponse>(this.urlWithQuery("/v1/skills", query)),
    refresh: (request: SkillsRefreshRequest = {}): Promise<SkillsListResponse> => {
      return this.http.request<SkillsListResponse>(this.urlWithQuery("/v1/skills/refresh", request), {
        method: "POST",
      });
    },
    suggest: (query: SkillsSuggestRequest): Promise<SkillsSuggestResponse> =>
      this.http.request<SkillsSuggestResponse>(this.urlWithQuery("/v1/skills/suggest", query)),
    read: (request: SkillsReadRequest): Promise<SkillsReadResponse> =>
      this.http.request<SkillsReadResponse>(this.url("/v1/skills/read"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    resolve: (request: SkillsResolveRequest): Promise<SkillsResolveResponse> =>
      this.http.request<SkillsResolveResponse>(this.url("/v1/skills/resolve"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
  };

  desktop = {
    open: (request: DesktopOpenRequest): Promise<DesktopViewGrant> =>
      this.http.request<DesktopViewGrant>(this.url("/v1/desktop/open"), { method: "POST", body: JSON.stringify(this.withComputer(request)) }),
    connect: (grant: DesktopViewGrant): WebSocket => {
      if (!this.desktopStream) throw new Error("Desktop media adapter is unavailable.");
      return this.desktopStream.connect(grant);
    },
  };

  browser = {
    operate: (request: BrowserRequest): Promise<BrowserSnapshot> =>
      this.http.request<BrowserSnapshot>(this.url("/v1/browser"), { method: "POST", body: JSON.stringify(this.withComputer(request)) }),
  };

  mcp = {
    import: (request: McpServerImportRequest): Promise<PluginInstallResponse> => this.http.request<PluginInstallResponse>(this.url("/v1/mcp/servers/import"), { method: "POST", body: JSON.stringify(this.withComputer(request)) }),
    startAuthentication: (request: McpAuthenticationStartRequest): Promise<McpAuthenticationStartResponse> => this.http.request<McpAuthenticationStartResponse>(this.url("/v1/mcp/servers/auth/start"), { method: "POST", body: JSON.stringify(this.withComputer(request)) }),
    readAuthentication: (request: McpAuthenticationReadRequest): Promise<McpAuthenticationResponse> => this.http.request<McpAuthenticationResponse>(this.url("/v1/mcp/servers/auth/read"), { method: "POST", body: JSON.stringify(this.withComputer(request)) }),
    updateCredentials: (request: McpCredentialsUpdateRequest): Promise<McpAuthenticationResponse> => this.http.request<McpAuthenticationResponse>(this.url("/v1/mcp/servers/credentials"), { method: "PUT", body: JSON.stringify(this.withComputer(request)) }),

    list: (request: McpServerListRequest = {}): Promise<McpServerListResponse> =>
      this.http.request<McpServerListResponse>(this.urlWithQuery("/v1/mcp/servers", request)),
  };

  plugin = {
    search: (request: PluginSearchRequest): Promise<PluginSearchResponse> =>
      this.http.request<PluginSearchResponse>(this.url("/v1/plugin/search"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    list: (request: PluginListRequest): Promise<PluginListResponse> =>
      this.http.request<PluginListResponse>(this.url("/v1/plugin/list"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    read: (request: PluginReadRequest): Promise<PluginReadResponse> =>
      this.http.request<PluginReadResponse>(this.url("/v1/plugin/read"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    install: (request: PluginInstallRequest): Promise<PluginInstallResponse> =>
      this.http.request<PluginInstallResponse>(this.url("/v1/plugin/install"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    update: (request: PluginUpdateRequest): Promise<PluginUpdateResponse> =>
      this.http.request<PluginUpdateResponse>(this.url("/v1/plugin/update"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    uninstall: (request: PluginUninstallRequest): Promise<PluginUninstallResponse> =>
      this.http.request<PluginUninstallResponse>(this.url("/v1/plugin/uninstall"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    enable: (request: PluginEnableRequest): Promise<PluginEnableResponse> =>
      this.http.request<PluginEnableResponse>(this.url("/v1/plugin/enable"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
      }),
    disable: (request: PluginDisableRequest): Promise<PluginDisableResponse> =>
      this.http.request<PluginDisableResponse>(this.url("/v1/plugin/disable"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(request)),
    }),
    sources: {
      list: (query: PluginSourceListRequest = {}): Promise<PluginSourceListResponse> =>
        this.http.request<PluginSourceListResponse>(this.urlWithQuery("/v1/plugin/sources", query)),
      add: (request: PluginSourceAddRequest): Promise<PluginSourceAddResponse> =>
        this.http.request<PluginSourceAddResponse>(this.url("/v1/plugin/sources"), {
          method: "POST",
          body: JSON.stringify(this.withComputer(request)),
        }),
      refresh: (request: PluginSourceRefreshRequest): Promise<PluginSourceRefreshResponse> =>
        this.http.request<PluginSourceRefreshResponse>(this.url("/v1/plugin/sources/refresh"), {
          method: "POST",
          body: JSON.stringify(this.withComputer(request)),
        }),
      remove: (request: PluginSourceRemoveRequest): Promise<PluginSourceRemoveResponse> =>
        this.http.request<PluginSourceRemoveResponse>(this.url("/v1/plugin/sources/remove"), {
          method: "POST",
          body: JSON.stringify(this.withComputer(request)),
        }),
    },
  };

  sessions = {
    list: (query?: SessionListRequest): Promise<SessionListResponse> =>
      this.http.request<SessionListResponse>(this.urlWithQuery("/v1/sessions", query && {
        ...query, includeAgentIdentity: query.includeAgentIdentity || undefined,
      })),
    activity: ({ sessionId, action }: SessionActivityParams): Promise<SessionActivityResponse> =>
      this.http.request<SessionActivityResponse>(this.url(`/v1/sessions/${encodeURIComponent(sessionId)}/activity`), {
        method: "POST",
        body: JSON.stringify(action),
      }),
    get: (request: SessionGetRequest): Promise<SessionGetResponse> =>
      this.http.request<SessionGetResponse>(this.urlWithQuery(`/v1/sessions/${request.sessionId}`,
        request.includeAgentIdentity ? { includeAgentIdentity: true } : undefined)),
    getById: (sessionId: string): Promise<SessionGetResponse> =>
      this.sessions.get({ sessionId }),
    patch: (request: SessionPatchRequest): Promise<SessionUpdateResponse> =>
      this.http.request<SessionUpdateResponse>(this.url(`/v1/sessions/${request.sessionId}`), {
        method: "PATCH",
        body: JSON.stringify(request),
      }),
    close: async (request: SessionCloseRequest): Promise<SessionCloseResponse> => {
      const response = await this.http.request<SessionCloseResponse>(this.url(`/v1/sessions/${request.sessionId}/close`), {
        method: "POST",
      });
      if (!response.success) {
        throw new Error("Session close did not succeed.");
      }
      return response;
    },
    closeById: (sessionId: string): Promise<SessionCloseResponse> =>
      this.sessions.close({ sessionId }),
    delete: async (request: SessionDeleteRequest): Promise<SessionDeleteResponse> => {
      const response = await this.http.request<SessionDeleteResponse>(this.url(`/v1/sessions/${request.sessionId}`), {
        method: "DELETE",
      });
      if (!response.success) {
        throw new Error("Session delete did not succeed.");
      }
      return response;
    },
    deleteById: (sessionId: string): Promise<SessionDeleteResponse> =>
      this.sessions.delete({ sessionId }),
    cancel: async (request: InterruptTurnRequest): Promise<InterruptTurnResponse> => {
      const response = await this.http.request<InterruptTurnResponse>(
        this.url("/v1/turns/interrupt"),
        {
          method: "POST",
          body: JSON.stringify(request),
        },
      );
      return response;
    },
    cancelById: (sessionId: string, turnId: string): Promise<InterruptTurnResponse> =>
      this.sessions.cancel({
        identity: { sessionId, turnId },
      }),
    compact: (request: SessionCompactRequest) =>
      this.http.request<SessionCompactResponse>(this.url(`/v1/sessions/${request.sessionId}/compact`), {
        method: "POST",
      }),
    compactById: (sessionId: string): Promise<SessionCompactResponse> =>
      this.sessions.compact({ sessionId }),
    clear: (request: SessionClearRequest) =>
      this.http.request<SessionClearResponse>(this.url(`/v1/sessions/${request.sessionId}/clear`), {
        method: "POST",
      }),
    clearById: (sessionId: string): Promise<SessionClearResponse> =>
      this.sessions.clear({ sessionId }),
    fork: (request: SessionForkRequest) =>
      this.http.request<SessionInfo>(this.url(`/v1/sessions/${encodeURIComponent(request.sessionId)}/fork`), {
        method: "POST", body: JSON.stringify(request),
      }),
    rebuildView: (request: SessionRebuildViewRequest) =>
      this.http.request<SessionRebuildViewResponse>(this.url(`/v1/sessions/${request.sessionId}/rebuild-view`), {
        method: "POST",
      }),
    activeTurn: (request: SessionActiveTurnRequest) =>
      this.http.request<SessionActiveTurnResponse>(this.url(`/v1/sessions/${request.sessionId}/active-turn`)),
    activeTurnById: (sessionId: string): Promise<SessionActiveTurnResponse> =>
      this.sessions.activeTurn({ sessionId }),
    subagents: (request: SessionSubagentsRequest) =>
      this.http.request<SessionSubagentsResponse>(
        this.urlWithQuery(`/v1/sessions/${encodeURIComponent(request.sessionId)}/subagents`, {
          cursor: request.cursor ?? undefined, limit: request.limit ?? undefined,
        }),
      ),
    history: async (request: SessionHistoryRequest): Promise<SessionHistoryResponse> => {
      return this.http.request<SessionHistoryResponse>(
        this.urlWithQuery(`/v1/sessions/${request.sessionId}/history`, {
          cursor: request.cursor ?? undefined,
          limit: request.limit ?? undefined,
          sort: request.sort ?? undefined,
        }),
      );
    },
    historyById: (sessionId: string): Promise<SessionHistoryResponse> =>
      this.sessions.history({ sessionId, cursor: null, limit: null }),
    recoverTimeline: async (request: RecoverTimelineRequest): Promise<RecoverTimelineResponse> => {
      return this.http.request<RecoverTimelineResponse>(
        this.urlWithQuery(`/v1/sessions/${request.sessionId}/timeline/recovery`, {
          after_event_id: request.afterEventId ?? undefined,
          limit: request.replayLimit ?? undefined,
        }),
      );
    },
    recoverTimelineById: (
      sessionId: string,
      afterEventId?: string,
      replayLimit?: number,
    ): Promise<RecoverTimelineResponse> =>
      this.sessions.recoverTimeline({
        sessionId,
        afterEventId: afterEventId ?? null,
        replayLimit: replayLimit ?? null,
      }),
  };

  private managedWorkerAction(
    action: "start" | "stop" | "reset" | "delete",
    { instanceId, ...body }: ManagedWorkerActionRequest | DeleteManagedWorkerRequest,
  ): Promise<ManagedWorkerResponse> {
    return this.http.request<ManagedWorkerResponse>(
      this.url(`/v1/computers/managed-worker/${encodeURIComponent(instanceId)}/${action}`),
      { method: "POST", body: JSON.stringify(body) },
    ).then(decodeManagedWorkerResponse);
  }

  agentProviders = {
    list: (request: GetNodeRequest): Promise<TrajectoryAPI.AgentProviderListResponse> => {
      const root = this.routeRoot ?? this;
      return root.http.request(root.url(`/v1/computers/${encodeURIComponent(request.nodeId)}/agent-providers`));
    },
  };

  agents = {
    list: (request: TrajectoryAPI.AgentListRequest = {}, signal?: AbortSignal): Promise<TrajectoryAPI.AgentListResponse> => {
      const query = new URLSearchParams();
      if (request.nodeId != null) query.set("nodeId", request.nodeId);
      if (request.agentId != null) query.set("agentId", request.agentId);
      if (request.query != null) query.set("query", request.query);
      if (request.cursor != null) query.set("cursor", request.cursor);
      if (request.limit != null) query.set("limit", String(request.limit));
      const root = this.routeRoot ?? this;
      const url = root.url(`/v1/agents${query.size ? `?${query.toString()}` : ""}`);
      return root.http.request(url, signal ? { signal } : undefined);
    },
    read: (request: TrajectoryAPI.AgentReadRequest): Promise<TrajectoryAPI.PersonalAgentInfo> => {
      const root = this.routeRoot ?? this;
      return root.http.request(root.url(`/v1/agents/${encodeURIComponent(request.agentRef.agentId)}?nodeId=${encodeURIComponent(request.agentRef.nodeId)}`));
    },
    create: (request: TrajectoryAPI.AgentCreateRequest): Promise<TrajectoryAPI.PersonalAgentInfo> => {
      const root = this.routeRoot ?? this;
      return root.http.request(root.url(`/v1/agents`), { method: "POST", body: JSON.stringify(request) });
    },
    update: (request: TrajectoryAPI.AgentUpdateRequest): Promise<TrajectoryAPI.PersonalAgentInfo> => {
      const root = this.routeRoot ?? this;
      return root.http.request(root.url(`/v1/agents/${encodeURIComponent(request.agentRef.agentId)}`), { method: "PUT", body: JSON.stringify(request) });
    },
    delete: (request: TrajectoryAPI.AgentDeleteRequest): Promise<TrajectoryAPI.AgentDeleteResponse> => {
      const root = this.routeRoot ?? this;
      return root.http.request(root.url(`/v1/agents/${encodeURIComponent(request.agentRef.agentId)}`), { method: "DELETE", body: JSON.stringify(request) });
    },
  };

  computers = {
    local: (): Promise<LocalComputerResponse> => this.http.request(this.url("/v1/computers/local")),
    readManagedWorker: (signal?: AbortSignal): Promise<ManagedWorkerResponse> =>
      (signal
        ? this.http.request<ManagedWorkerResponse>(this.url("/v1/computers/managed-worker"), { signal })
        : this.http.request<ManagedWorkerResponse>(this.url("/v1/computers/managed-worker"))
      ).then(decodeManagedWorkerResponse),
    createManagedWorker: (): Promise<ManagedWorkerResponse> =>
      this.http.request<ManagedWorkerResponse>(this.url("/v1/computers/managed-worker"), { method: "POST", body: "{}" }).then(decodeManagedWorkerResponse),
    startManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("start", request),
    stopManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("stop", request),
    resetManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("reset", request),
    deleteManagedWorker: (request: DeleteManagedWorkerRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("delete", request),
    delete: (request: DeleteComputerRequest): Promise<DeleteComputerResponse> =>
      this.http.request<DeleteComputerResponse>(this.url(`/v1/computers/${encodeURIComponent(request.nodeId)}`), { method: "DELETE" }),
    list: (request: ComputerListRequest = {}, signal?: AbortSignal): Promise<ComputerListResponse> => {
      const query = new URLSearchParams();
      if (request.query != null) query.set("query", request.query);
      if (request.cursor != null) query.set("cursor", request.cursor);
      if (request.limit != null) query.set("limit", String(request.limit));
      const suffix = query.size ? `?${query.toString()}` : "";
      const url = this.url(`/v1/computers${suffix}`);
      return signal ? this.http.request<ComputerListResponse>(url, { signal }) : this.http.request<ComputerListResponse>(url);
    },
    read: (request: GetNodeRequest, signal?: AbortSignal): Promise<NodeInfo> => {
      const url = this.url(`/v1/computers/${encodeURIComponent(request.nodeId)}`);
      return signal ? this.http.request<NodeInfo>(url, { signal }) : this.http.request<NodeInfo>(url);
    },
    create: (request: CreateNodeRequest): Promise<CreatedNode> =>
      this.http.request<CreatedNode>(this.url("/v1/computers"), { method: "POST", body: JSON.stringify(request) }),
    rename: (request: RenameComputerRequest): Promise<NodeInfo> =>
      this.http.request<NodeInfo>(this.url(`/v1/computers/${encodeURIComponent(request.nodeId)}/name`), { method: "PATCH", body: JSON.stringify(request) }),
    setStatus: (request: SetComputerStatusRequest): Promise<NodeInfo> =>
      this.http.request<NodeInfo>(this.url(`/v1/computers/${encodeURIComponent(request.nodeId)}/status`), { method: "PUT", body: JSON.stringify(request) }),
    rotateCredential: (request: RotateCredentialRequest): Promise<NodeCredential> =>
      this.http.request<NodeCredential>(this.url(`/v1/computers/${encodeURIComponent(request.nodeId)}/credential`), { method: "POST", body: JSON.stringify(request) }),
  };

  projects = {
    list: (request: ProjectListRequest = {}): Promise<ProjectListResponse> =>
      this.http.request<ProjectListResponse>(this.urlWithQuery("/v1/projects", request)),
    get: (request: ProjectReadRequest): Promise<ProjectReadResponse> =>
      this.http.request<ProjectReadResponse>(this.url(`/v1/projects/${request.project_id}`)),
    getById: (projectId: string): Promise<ProjectReadResponse> =>
      this.projects.get({ project_id: projectId }),
    create: (body: ProjectCreateRequest): Promise<ProjectCreateResponse> =>
      this.http.request<ProjectCreateResponse>(this.url("/v1/projects"), {
        method: "POST",
        body: JSON.stringify(this.withComputer(body)),
      }),
    patch: (request: ProjectPatchRequest): Promise<ProjectPatchResponse> =>
      this.http.request<ProjectPatchResponse>(this.url(`/v1/projects/${request.project_id}`), {
        method: "PATCH",
        body: JSON.stringify(request),
      }),
    patchById: (projectId: string, patch: ProjectPatch): Promise<ProjectPatchResponse> =>
      this.projects.patch({ project_id: projectId, name: patch.name }),
    delete: (request: ProjectDeleteRequest): Promise<ProjectDeleteResponse> =>
      this.http.request<ProjectDeleteResponse>(this.url(`/v1/projects/${request.project_id}`), {
        method: "DELETE",
      }),
    deleteById: (projectId: string): Promise<ProjectDeleteResponse> =>
      this.projects.delete({ project_id: projectId }),
  };

  files = {
    preview: createFilePreviewClient({
      prepare: (request: import("./types").FilePreviewPrepareRequest) =>
        this.http.request<import("./types").FilePreviewDescriptor>(this.url("/v1/file-previews"), { method: "POST", body: JSON.stringify({ ...request, source: request.source.kind === "file" ? this.withComputer(request.source) : request.source }) }),
      read: (request: import("./types").FilePreviewReadRequest) =>
        this.http.request<import("./types").FilePreviewContent>(this.url("/v1/file-previews/read"), { method: "POST", body: JSON.stringify(request) }),
      close: (request: import("./types").FilePreviewCloseRequest, signal?: AbortSignal) =>
        this.http.request<import("./types").FilePreviewCloseResponse>(this.url("/v1/file-previews/close"), { method: "POST", body: JSON.stringify(request), signal }),
    }, (preview, path) => `${preview.resourceBaseUrl ?? this.url(`/v1/file-previews/resources/${encodeURIComponent(preview.previewId)}/`)}${path.split("/").map(encodeURIComponent).join("/")}`),

    upload: (
      request: FileUploadRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<FileUploadResponse> => {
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
      return this.http.request<FileUploadResponse>(this.url("/v1/files"), {
        method: "POST",
        body: form,
        signal: options.signal,
        onUploadProgress: options.onProgress,
      });
    },
    list: (request: FileListRequest = {}): Promise<FileListResponse> => {
      const query = new URLSearchParams();
      if (request.sessionId !== undefined) query.set("sessionId", request.sessionId);
      if (request.cursor !== undefined) {
        query.set("cursor", request.cursor);
      }
      if (request.limit !== undefined) {
        query.set("limit", String(request.limit));
      }
      if (request.scope?.type === "personal") {
        query.set("scope", "personal");
      } else if (request.scope?.type === "project") {
        query.set("scope", "project");
        query.set("projectId", request.scope.projectId);
      }
      for (const tag of request.tags ?? []) {
        query.append("tag", tag);
      }
      const serialized = query.toString();
      return this.http.request<FileListResponse>(
        this.url(`/v1/files${serialized ? `?${serialized}` : ""}`),
      );
    },
    read: (request: FileReadRequest): Promise<FileReadResponse> =>
      this.http.request<FileReadResponse>(
        this.url(`/v1/files/${encodeURIComponent(request.fileId)}`),
      ),
    content: (request: FileReadRequest): Promise<import("./types").FileDownloadResponse> =>
      this.http.request<import("./generated/app-protocol").FileContentResponse>(this.url(`/v1/files/${encodeURIComponent(request.fileId)}/content`)).then(decodeFileContent),
    update: (request: FileUpdateRequest): Promise<FileUpdateResponse> => {
      const { fileId, ...body } = request;
      return this.http.request<FileUpdateResponse>(
        this.url(`/v1/files/${encodeURIComponent(fileId)}`),
        {
          method: "PATCH",
          body: JSON.stringify(body),
        },
      );
    },
    delete: (request: FileDeleteRequest): Promise<FileDeleteResponse> =>
      this.http.request<FileDeleteResponse>(
        this.url(`/v1/files/${encodeURIComponent(request.fileId)}`),
        { method: "DELETE" },
      ),
  };

  fs = {
    gitCheckout: (request: import("./generated/app-protocol").GitCheckoutRequest) =>
      this.http.request<import("./generated/app-protocol").GitCheckoutResponse>(this.url("/v1/git/checkout/read"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    directory: {
      read: (query: FsDirectoryReadRequest = { path: null }): Promise<FsDirectoryReadResponse> =>
        this.http.request<FsDirectoryReadResponse>(
          this.urlWithQuery("/v1/fs/directory", {
            path: query?.path ?? undefined,
            nodeId: query?.nodeId ?? undefined,
            wakeIfSleeping: query?.wakeIfSleeping ?? undefined,
          }),
        ),
      create: (body: FsDirectoryCreateRequest): Promise<FsDirectoryCreateResponse> =>
        this.http.request<FsDirectoryCreateResponse>(this.url("/v1/fs/directory"), {
          method: "POST",
          body: JSON.stringify(this.withComputer(body)),
        }),
    },
  };

  memory = {
    list: (query?: MemoryFileListRequest): Promise<MemoryFileListResponse> =>
      this.http.request<MemoryFileListResponse>(
        this.urlWithQuery("/v1/memory/files", query),
      ),
    get: (request: MemoryFileReadRequest) =>
      this.http.request<MemoryFileReadResponse>(this.urlWithQuery(`/v1/memory/files/${request.date}`, { nodeId: request.nodeId })),
    put: (request: MemoryFileWriteRequest) =>
      this.http.request<MemoryFileWriteResponse>(this.url(`/v1/memory/files/${request.date}`), {
        method: "PUT",
        body: JSON.stringify(this.withComputer(request)),
      }),
    search: async (
      query: MemorySearchRequest,
      options?: RequestControlOptions,
    ): Promise<MemorySearchResponse> => {
      const requestOptions = options?.signal ? { signal: options.signal } : undefined;
      const url = this.urlWithQuery("/v1/memory/search", query);
      return requestOptions
        ? await this.http.request<MemorySearchResponse>(url, requestOptions)
        : await this.http.request<MemorySearchResponse>(url);
    },
    getEntry: (request: MemoryGetRequest): Promise<MemoryGetResponse> =>
      this.http.request<MemoryGetResponse>(
        this.urlWithQuery(`/v1/memory/entries/${encodeURIComponent(request.memoryId)}`, { nodeId: request.nodeId }),
      ),
  };

  workspaceDocs = {
    info: (request: WorkspaceInfoRequest = {}): Promise<WorkspaceInfoResponse> =>
      this.http.request<WorkspaceInfoResponse>(this.urlWithQuery("/v1/workspace/info", request)),
    list: (request: AutomationProtocol.WorkspaceDocListRequest = {}): Promise<WorkspaceDocListResponse> =>
      this.http.request<WorkspaceDocListResponse>(this.urlWithQuery("/v1/workspace/docs", request)),
    get: (kind: WorkspaceDocKind, target: AutomationProtocol.WorkspaceDocListRequest = {}) =>
      this.http.request<WorkspaceDocReadResponse>(this.urlWithQuery(`/v1/workspace/docs/${kind}`, target)),
    put: (kind: WorkspaceDocKind, request: DocUpdateRequest, target: AutomationProtocol.WorkspaceDocListRequest = {}) =>
      this.http.request<WorkspaceDocWriteResponse>(this.urlWithQuery(`/v1/workspace/docs/${kind}`, target), {
        method: "PUT",
        body: JSON.stringify(request),
      }),
  };

  automation = {
    read: (request: AutomationProtocol.SessionAutomationReadRequest): Promise<AutomationProtocol.SessionAutomationSnapshot> => this.http.request<AutomationProtocol.SessionAutomationSnapshot>(this.url("/v1/automation/read"), { method: "POST", body: JSON.stringify(request) }),
    execute: (request: AutomationProtocol.AutomationRequest): Promise<AutomationProtocol.AutomationControlResult> => this.http.request<AutomationProtocol.AutomationControlResult>(this.url("/v1/automation/execute"), { method: "POST", body: JSON.stringify(request) }),
    list: (request: AutomationProtocol.AutomationListRequest): Promise<AutomationProtocol.AutomationListResponse> => this.http.request<AutomationProtocol.AutomationListResponse>(this.url("/v1/automation/list"), { method: "POST", body: JSON.stringify(request) }),
    commandCatalog: (request: AutomationProtocol.AutomationCommandCatalogRequest): Promise<AutomationProtocol.AutomationCommandCatalogResponse> => this.http.request<AutomationProtocol.AutomationCommandCatalogResponse>(this.url("/v1/automation/command-catalog"), { method: "POST", body: JSON.stringify(request) }),
    resolveCommand: (request: AutomationProtocol.AutomationCommandResolveRequest): Promise<AutomationProtocol.AutomationCommandResolveResponse> => this.http.request<AutomationProtocol.AutomationCommandResolveResponse>(this.url("/v1/automation/resolve-command"), { method: "POST", body: JSON.stringify(request) }),
  };

  builtinJobs = {
    list: (request: AutomationProtocol.BuiltinJobListRequest): Promise<AutomationProtocol.BuiltinJobListResponse> => this.http.request<AutomationProtocol.BuiltinJobListResponse>(this.url("/v1/builtin-job/list"), { method: "POST", body: JSON.stringify(request) }),
    control: (request: AutomationProtocol.BuiltinJobControlRequest): Promise<AutomationProtocol.BuiltinJobInfo> => this.http.request<AutomationProtocol.BuiltinJobInfo>(this.url("/v1/builtin-job/control"), { method: "POST", body: JSON.stringify(request) }),
  };

  messageQueue = {
    add: (request: MessageQueueAddRequest): Promise<MessageQueue> =>
      this.http.request<MessageQueue>(this.url("/v1/message-queue/add"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    list: (request: MessageQueueListRequest): Promise<MessageQueue> =>
      this.http.request<MessageQueue>(this.url("/v1/message-queue/list"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    update: (request: MessageQueueUpdateRequest): Promise<MessageQueue> =>
      this.http.request<MessageQueue>(this.url("/v1/message-queue/update"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    delete: (request: MessageQueueDeleteRequest): Promise<MessageQueue> =>
      this.http.request<MessageQueue>(this.url("/v1/message-queue/delete"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    reorder: (request: MessageQueueReorderRequest): Promise<MessageQueue> =>
      this.http.request<MessageQueue>(this.url("/v1/message-queue/reorder"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    start: (request: MessageQueueStartRequest): Promise<StartTurnResponse> =>
      this.http.request<StartTurnResponse>(this.url("/v1/message-queue/start"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
  };

  turns = {
    input: (request: SubmitTurnInputRequest): Promise<SubmitTurnInputResponse> =>
      this.http.request<SubmitTurnInputResponse>(this.url("/v1/turns/input"), {
        method: "POST",
        body: JSON.stringify(request),
      }),
    start: (request: StartTurnRequest) =>
      this.turns.startWithIdempotencyKey(request, request.clientRequestId ?? createIdempotencyKey()),
    startWithIdempotencyKey: (
      request: StartTurnRequest,
      idempotencyKey: string,
    ) =>
      this.http.request<StartTurnResponse>(this.url("/v1/turns/start"), {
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
      request: RetryTurnRequest,
      idempotencyKey: string,
    ) =>
      this.http.request<StartTurnResponse>(this.url("/v1/turns/retry"), {
        method: "POST",
        headers: {
          "idempotency-key": idempotencyKey,
        },
        body: JSON.stringify(request),
      }),
    retry: (request: RetryTurnRequest) =>
      this.turns.retryWithIdempotencyKey(
        request,
        `retry_${request.clientMessageId}_${request.retryOfMessageId}`,
      ),
    events: (
      sessionId: string,
      afterEventId: string | undefined,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
      options?: SessionEventStreamOptions,
    ) => {
      const query = new URLSearchParams();
      if (afterEventId) {
        query.set("after_event_id", afterEventId);
      }
      if (options?.persistent) {
        query.set("close_when_idle", "false");
      }
      const serializedQuery = query.toString();
      return this.streamAdapter.stream(
        this.url(`/v1/sessions/${sessionId}/events${serializedQuery ? `?${serializedQuery}` : ""}`),
        {
          method: "GET",
          headers: {
            Accept: "text/event-stream",
          },
          signal,
          onOpen: options?.onOpen,
        },
        (data, event) => {
          if (data === "[DONE]") {
            return;
          }
          const payload = parseTalosJson(data);
          if (event === "session/activeTurnChanged") {
            options?.onActiveTurnChanged?.(payload as SessionActiveTurnChangedNotification);
            return;
          }
          if (event === "automation/changed") {
            options?.onAutomationChanged?.(payload as AutomationProtocol.AutomationChangedNotification);
            return;
          }
          if (event === "messageQueue/changed") {
            options?.onMessageQueueChanged?.(payload as MessageQueueChangedNotification);
            return;
          }
          const terminated = normalizeSubscriptionTerminatedEvent(payload);
          if (terminated) {
            if (terminated.reason === "completed") {
              return;
            }
            throw new TalosStreamTerminatedError(terminated);
          }
          onEvent(parseTimelineEvent(payload));
        },
      );
    },
    eventsForTurn: async (
      sessionId: string,
      turnId: string,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
      afterEventId?: string,
    ): Promise<void> => {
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
        );
      } catch (error) {
        if (!completed) {
          throw error;
        }
      } finally {
        signal?.removeEventListener("abort", abortFromCaller);
      }
    },
    startEvents: async (
      request: StartTurnRequest,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.start({
        ...request,
        clientRequestId: request.clientRequestId ?? createIdempotencyKey(),
      });
      await this.turns.eventsForTurn(request.sessionId, ack.turnId, onEvent, signal);
    },
    retryEvents: async (
      request: RetryTurnRequest,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.retry(request);
      await this.turns.eventsForTurn(request.sessionId, ack.turnId, onEvent, signal);
    },
  };

}

function createIdempotencyKey() {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return `msg_${globalThis.crypto.randomUUID()}`;
  }
  return `msg_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

function normalizeSubscriptionTerminatedEvent(
  value: unknown,
): SubscriptionTerminatedEvent | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const candidate = value as Partial<SubscriptionTerminatedEvent>;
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
  };
}

function isTerminalTimelineEvent(event: TimelineEvent): boolean {
  return event.event.type === "agent" && (event.event.data.payload.type === "turnCompleted" || event.event.data.payload.type === "turnFailed");
}
