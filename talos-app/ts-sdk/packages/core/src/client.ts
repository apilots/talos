import { createAutomationRpc, createBuiltinJobRpc, createMessageQueueRpc, createPluginRpc, createSwarmRpc, type GatewayRpcCall } from "./generated/gateway-client";
import type * as AutomationProtocol from "./generated/app-protocol";
import { createTrajectoryClient } from "./trajectory";
import type * as TrajectoryAPI from "./generated/app-protocol";
import { createFilePreviewClient } from "./file-preview";
import { decodeFileContent } from "./file-content";
import type { DeleteManagedWorkerRequest, LocalComputerResponse, ManagedWorkerActionRequest, ManagedWorkerResponse } from "./generated/app-protocol";
import type { WorkerRuntimeCandidate, WorkerRuntimeSettingsResponse } from "./generated/app-protocol";
import type { DesktopStreamAdapter, FileUploadOptions, HttpAdapter, HttpMethod, HttpRequestOptions, StreamAdapter } from "./adapters";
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
  MessageQueueChangedNotification,
  ModelListRequest,
  WorkspaceInfoRequest,
  ModelListResponse,
  ProfileReadResponse,
  PluginInstallResponse,
  McpAuthenticationStartRequest, McpAuthenticationStartResponse,
  McpServerImportRequest, McpAuthenticationReadRequest, McpCredentialsUpdateRequest, McpAuthenticationResponse,
  McpServerListRequest,
  McpServerListResponse,
  PluginSourceAddRequest,
  PluginSourceAddResponse,
  PluginSourceListRequest,
  PluginSourceListResponse,
  PluginSourceRefreshRequest,
  PluginSourceRefreshResponse,
  PluginSourceRemoveRequest,
  PluginSourceRemoveResponse,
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
  SessionGetRequest,
  SessionGetResponse,
  SessionActiveTurnResponse,
  SessionActiveTurnChangedNotification,
  SessionActivityParams,
  SessionActivityResponse,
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
  turnId?: string;
  onOpen?: () => void;
  onAutomationChanged?: (notification: AutomationProtocol.AutomationChangedNotification) => void;
  onMessageQueueChanged?: (notification: MessageQueueChangedNotification) => void;
  onActiveTurnChanged?: (notification: SessionActiveTurnChangedNotification) => void;
}

export class TalosStreamTerminatedError extends Error {
  public readonly reason: SubscriptionTerminatedEvent["reason"];
  public readonly responseMessage: string;
  public readonly error: SubscriptionTerminatedEvent["error"];

  constructor(event: SubscriptionTerminatedEvent) {
    super(event.message);
    this.name = "TalosStreamTerminatedError";
    this.reason = event.reason;
    this.responseMessage = event.message;
    this.error = event.error;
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

  private getJson<TRes>(path: string, signal?: AbortSignal): Promise<TRes> {
    const url = this.url(path);
    return signal ? this.http.request<TRes>(url, { signal }) : this.http.request<TRes>(url);
  }

  private getQueryJson<TRes, TQuery extends object>(
    path: string,
    query?: TQuery,
    signal?: AbortSignal,
  ): Promise<TRes> {
    const url = this.urlWithQuery(path, query);
    return signal ? this.http.request<TRes>(url, { signal }) : this.http.request<TRes>(url);
  }

  private jsonRequest<TRes>(
    method: HttpMethod,
    path: string,
    body?: unknown,
    signal?: AbortSignal,
  ): Promise<TRes> {
    const options: HttpRequestOptions = { method };
    if (body !== undefined) {
      options.body = JSON.stringify(body);
    }
    if (signal) {
      options.signal = signal;
    }
    return this.http.request<TRes>(this.url(path), options);
  }

  private scopedJson<TReq extends object, TRes>(
    method: "POST" | "PUT",
    path: string,
    request: TReq,
  ): Promise<TRes> {
    return this.jsonRequest<TRes>(method, path, this.withComputer(request));
  }

  trajectory = createTrajectoryClient({
    capabilities: (): Promise<TrajectoryAPI.TrajectoryCapabilitiesResponse> =>
      this.getJson("/v1/trajectory/capabilities"),
    readTurn: (request: TrajectoryAPI.TrajectoryReadTurnRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadTurnResponse> =>
      this.jsonRequest("POST", "/v1/trajectory/turn/read", request, signal),
    readRequest: (request: TrajectoryAPI.TrajectoryReadModelRequestRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadModelRequestResponse> =>
      this.jsonRequest("POST", "/v1/trajectory/request/read", request, signal),
    readTool: (request: TrajectoryAPI.TrajectoryReadToolRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadToolResponse> =>
      this.jsonRequest("POST", "/v1/trajectory/tool/read", request, signal),
    readPayload: (request: TrajectoryAPI.TrajectoryReadPayloadRequest, signal?: AbortSignal): Promise<TrajectoryAPI.TrajectoryReadPayloadResponse> =>
      this.jsonRequest("POST", "/v1/trajectory/payload/read", request, signal),
  });
  capabilities = {
    read: (): Promise<AutomationProtocol.ServerCapabilities> => this.getJson("/v1/capabilities"),
  };

  auth = {
    logout: async (): Promise<void> => {
      await this.jsonRequest<void>("POST", "/v1/auth/logout");
    },
  };

  /** Server-owned administration. The selected Computer does not scope these calls. */
  workerRuntime = {
    read: (): Promise<WorkerRuntimeSettingsResponse> => this.getJson("/v1/worker-runtime"),
    validate: (candidate: WorkerRuntimeCandidate): Promise<null> =>
      this.jsonRequest("POST", "/v1/worker-runtime/validate", candidate),
    update: (candidate: WorkerRuntimeCandidate): Promise<WorkerRuntimeSettingsResponse> =>
      this.jsonRequest("PUT", "/v1/worker-runtime", candidate),
  };

  user = {
    current: (): Promise<UserCurrentResponse> => this.getJson("/v1/user"),
  };

  profile = {
    read: (): Promise<ProfileReadResponse> => this.getJson("/v1/profile"),
  };

  llm = {
    get: (target: { nodeId?: string } = {}): Promise<ConfigResponse> =>
      this.getQueryJson("/v1/llm", target),
    update: (config: LlmConfig, target: { nodeId?: string } = {}): Promise<ConfigResponse> =>
      this.http.request<ConfigResponse>(this.urlWithQuery("/v1/llm", target), {
        method: "PUT",
        body: JSON.stringify(config),
      }),
  };

  config = {
    reload: (target: { nodeId?: string } = {}): Promise<import("./types").ConfigReloadResponse> =>
      this.http.request(this.urlWithQuery("/v1/config/reload", target), { method: "POST" }),
    get: (path: ConfigPath = "llm", target: { nodeId?: string } = {}): Promise<ConfigResponse> =>
      this.getQueryJson(`/v1/config/${path}`, target),
    update: (value: ConfigValue, target: { nodeId?: string } = {}): Promise<ConfigResponse> =>
      this.http.request<ConfigResponse>(this.urlWithQuery("/v1/config", target), {
        method: "PUT",
        body: JSON.stringify(value),
      }),
  };

  models = {
    list: (request: ModelListRequest = {}): Promise<ModelListResponse> =>
      this.getQueryJson("/v1/models", request),
  };

  skills = {
    list: (query?: SkillsListRequest): Promise<SkillsListResponse> =>
      this.getQueryJson("/v1/skills", query),
    refresh: (request: SkillsRefreshRequest = {}): Promise<SkillsListResponse> =>
      this.http.request<SkillsListResponse>(this.urlWithQuery("/v1/skills/refresh", request), {
        method: "POST",
      }),
    suggest: (query: SkillsSuggestRequest): Promise<SkillsSuggestResponse> =>
      this.getQueryJson("/v1/skills/suggest", query),
    read: (request: SkillsReadRequest): Promise<SkillsReadResponse> =>
      this.scopedJson("POST", "/v1/skills/read", request),
    resolve: (request: SkillsResolveRequest): Promise<SkillsResolveResponse> =>
      this.scopedJson("POST", "/v1/skills/resolve", request),
  };

  desktop = {
    open: (request: DesktopOpenRequest): Promise<DesktopViewGrant> =>
      this.scopedJson("POST", "/v1/desktop/open", request),
    connect: (grant: DesktopViewGrant): WebSocket => {
      if (!this.desktopStream) throw new Error("Desktop media adapter is unavailable.");
      return this.desktopStream.connect(grant);
    },
  };

  browser = {
    operate: (request: BrowserRequest): Promise<BrowserSnapshot> =>
      this.scopedJson("POST", "/v1/browser", request),
  };

  mcp = {
    import: (request: McpServerImportRequest): Promise<PluginInstallResponse> =>
      this.scopedJson("POST", "/v1/mcp/servers/import", request),
    startAuthentication: (request: McpAuthenticationStartRequest): Promise<McpAuthenticationStartResponse> =>
      this.scopedJson("POST", "/v1/mcp/servers/auth/start", request),
    readAuthentication: (request: McpAuthenticationReadRequest): Promise<McpAuthenticationResponse> =>
      this.scopedJson("POST", "/v1/mcp/servers/auth/read", request),
    updateCredentials: (request: McpCredentialsUpdateRequest): Promise<McpAuthenticationResponse> =>
      this.scopedJson("PUT", "/v1/mcp/servers/credentials", request),
    list: (request: McpServerListRequest = {}): Promise<McpServerListResponse> =>
      this.getQueryJson("/v1/mcp/servers", request),
  };

  plugin = {
    ...createPluginRpc((method, request) => this.scopedJson("POST", `/v1/${method}`, request)),
    sources: {
      list: (query: PluginSourceListRequest = {}): Promise<PluginSourceListResponse> =>
        this.getQueryJson("/v1/plugin/sources", query),
      add: (request: PluginSourceAddRequest): Promise<PluginSourceAddResponse> =>
        this.scopedJson("POST", "/v1/plugin/sources", request),
      refresh: (request: PluginSourceRefreshRequest): Promise<PluginSourceRefreshResponse> =>
        this.scopedJson("POST", "/v1/plugin/sources/refresh", request),
      remove: (request: PluginSourceRemoveRequest): Promise<PluginSourceRemoveResponse> =>
        this.scopedJson("POST", "/v1/plugin/sources/remove", request),
    },
  };

  sessions = {
    list: (query?: SessionListRequest): Promise<SessionListResponse> =>
      this.getQueryJson("/v1/sessions", query && {
        ...query, includeAgentIdentity: query.includeAgentIdentity || undefined,
      }),
    get: (request: SessionGetRequest): Promise<SessionGetResponse> =>
      this.getQueryJson(`/v1/sessions/${request.sessionId}`, {
        includeAgentIdentity: request.includeAgentIdentity || undefined,
      }),
    getById: (sessionId: string): Promise<SessionGetResponse> =>
      this.sessions.get({ sessionId }),
    patch: (request: SessionPatchRequest): Promise<SessionUpdateResponse> =>
      this.jsonRequest("PATCH", `/v1/sessions/${request.sessionId}`, request),
    close: async (request: SessionCloseRequest): Promise<SessionCloseResponse> => {
      const response = await this.jsonRequest<SessionCloseResponse>("POST", `/v1/sessions/${request.sessionId}/close`);
      if (!response.success) {
        throw new Error("Session close did not succeed.");
      }
      return response;
    },
    closeById: (sessionId: string): Promise<SessionCloseResponse> =>
      this.sessions.close({ sessionId }),
    delete: async (request: SessionDeleteRequest): Promise<SessionDeleteResponse> => {
      const response = await this.jsonRequest<SessionDeleteResponse>("DELETE", `/v1/sessions/${request.sessionId}`);
      if (!response.success) {
        throw new Error("Session delete did not succeed.");
      }
      return response;
    },
    deleteById: (sessionId: string): Promise<SessionDeleteResponse> =>
      this.sessions.delete({ sessionId }),
    cancel: (request: InterruptTurnRequest): Promise<InterruptTurnResponse> =>
      this.jsonRequest("POST", "/v1/turns/interrupt", request),
    cancelById: (sessionId: string, turnId: string): Promise<InterruptTurnResponse> =>
      this.sessions.cancel({
        identity: { sessionId, turnId },
      }),
    compact: (request: SessionCompactRequest): Promise<SessionCompactResponse> =>
      this.jsonRequest("POST", `/v1/sessions/${request.sessionId}/compact`),
    compactById: (sessionId: string): Promise<SessionCompactResponse> =>
      this.sessions.compact({ sessionId }),
    clear: (request: SessionClearRequest): Promise<SessionClearResponse> =>
      this.jsonRequest("POST", `/v1/sessions/${request.sessionId}/clear`),
    clearById: (sessionId: string): Promise<SessionClearResponse> =>
      this.sessions.clear({ sessionId }),
    fork: (request: SessionForkRequest): Promise<SessionInfo> =>
      this.jsonRequest("POST", `/v1/sessions/${encodeURIComponent(request.sessionId)}/fork`, request),
    rebuildView: (request: SessionRebuildViewRequest): Promise<SessionRebuildViewResponse> =>
      this.jsonRequest("POST", `/v1/sessions/${request.sessionId}/rebuild-view`),
    activeTurn: (request: SessionActiveTurnRequest): Promise<SessionActiveTurnResponse> =>
      this.getJson(`/v1/sessions/${request.sessionId}/active-turn`),
    activeTurnById: (sessionId: string): Promise<SessionActiveTurnResponse> =>
      this.sessions.activeTurn({ sessionId }),
    activity: ({ sessionId, action }: SessionActivityParams): Promise<SessionActivityResponse> =>
      this.jsonRequest("POST", `/v1/sessions/${encodeURIComponent(sessionId)}/activity`, action),
    subagents: (request: SessionSubagentsRequest): Promise<SessionSubagentsResponse> =>
      this.getQueryJson(`/v1/sessions/${encodeURIComponent(request.sessionId)}/subagents`, {
        cursor: request.cursor ?? undefined,
        limit: request.limit ?? undefined,
      }),
    history: (request: SessionHistoryRequest): Promise<SessionHistoryResponse> =>
      this.getQueryJson(`/v1/sessions/${request.sessionId}/history`, {
        cursor: request.cursor ?? undefined,
        limit: request.limit ?? undefined,
        sort: request.sort ?? undefined,
      }),
    historyById: (sessionId: string): Promise<SessionHistoryResponse> =>
      this.sessions.history({ sessionId, cursor: null, limit: null }),
    recoverTimeline: (request: RecoverTimelineRequest): Promise<RecoverTimelineResponse> =>
      this.getQueryJson(`/v1/sessions/${request.sessionId}/timeline/recovery`, {
        after_event_id: request.afterEventId ?? undefined,
        limit: request.replayLimit ?? undefined,
      }),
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
    return this.jsonRequest<ManagedWorkerResponse>(
      "POST",
      `/v1/computers/managed-worker/${encodeURIComponent(instanceId)}/${action}`,
      body,
    ).then(decodeManagedWorkerResponse);
  }

  agentProviders = {
    list: ({ nodeId }: GetNodeRequest): Promise<TrajectoryAPI.AgentProviderListResponse> =>
      (this.routeRoot ?? this).getJson(`/v1/computers/${encodeURIComponent(nodeId)}/agent-providers`),
  };

  agents = {
    list: (
      { nodeId, agentId, query, cursor, limit }: TrajectoryAPI.AgentListRequest = {},
      signal?: AbortSignal,
    ): Promise<TrajectoryAPI.AgentListResponse> => {
      const root = this.routeRoot ?? this;
      return root.http.request(
        root.urlWithQuery("/v1/agents", { nodeId, agentId, query, cursor, limit }),
        signal ? { signal } : undefined,
      );
    },
    read: ({ agentRef }: TrajectoryAPI.AgentReadRequest): Promise<TrajectoryAPI.PersonalAgentInfo> =>
      (this.routeRoot ?? this).getQueryJson(`/v1/agents/${encodeURIComponent(agentRef.agentId)}`, {
        nodeId: agentRef.nodeId,
      }),
    create: (request: TrajectoryAPI.AgentCreateRequest): Promise<TrajectoryAPI.PersonalAgentInfo> =>
      (this.routeRoot ?? this).jsonRequest("POST", "/v1/agents", request),
    update: (request: TrajectoryAPI.AgentUpdateRequest): Promise<TrajectoryAPI.PersonalAgentInfo> =>
      (this.routeRoot ?? this).jsonRequest("PUT", `/v1/agents/${encodeURIComponent(request.agentRef.agentId)}`, request),
    delete: (request: TrajectoryAPI.AgentDeleteRequest): Promise<TrajectoryAPI.AgentDeleteResponse> =>
      (this.routeRoot ?? this).jsonRequest("DELETE", `/v1/agents/${encodeURIComponent(request.agentRef.agentId)}`, request),
  };

  computers = {
    local: (): Promise<LocalComputerResponse> => this.getJson("/v1/computers/local"),
    readManagedWorker: (signal?: AbortSignal): Promise<ManagedWorkerResponse> =>
      this.getJson<ManagedWorkerResponse>("/v1/computers/managed-worker", signal).then(decodeManagedWorkerResponse),
    createManagedWorker: (): Promise<ManagedWorkerResponse> =>
      this.jsonRequest<ManagedWorkerResponse>("POST", "/v1/computers/managed-worker", {}).then(decodeManagedWorkerResponse),
    startManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("start", request),
    stopManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("stop", request),
    resetManagedWorker: (request: ManagedWorkerActionRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("reset", request),
    deleteManagedWorker: (request: DeleteManagedWorkerRequest): Promise<ManagedWorkerResponse> =>
      this.managedWorkerAction("delete", request),
    delete: (request: DeleteComputerRequest): Promise<DeleteComputerResponse> =>
      this.jsonRequest("DELETE", `/v1/computers/${encodeURIComponent(request.nodeId)}`),
    list: (request: ComputerListRequest = {}, signal?: AbortSignal): Promise<ComputerListResponse> => {
      const query = new URLSearchParams();
      if (request.query != null) query.set("query", request.query);
      if (request.cursor != null) query.set("cursor", request.cursor);
      if (request.limit != null) query.set("limit", String(request.limit));
      const suffix = query.size ? `?${query.toString()}` : "";
      return this.getJson(`/v1/computers${suffix}`, signal);
    },
    read: (request: GetNodeRequest, signal?: AbortSignal): Promise<NodeInfo> =>
      this.getJson(`/v1/computers/${encodeURIComponent(request.nodeId)}`, signal),
    create: (request: CreateNodeRequest): Promise<CreatedNode> =>
      this.jsonRequest("POST", "/v1/computers", request),
    rename: (request: RenameComputerRequest): Promise<NodeInfo> =>
      this.jsonRequest("PATCH", `/v1/computers/${encodeURIComponent(request.nodeId)}/name`, request),
    setStatus: (request: SetComputerStatusRequest): Promise<NodeInfo> =>
      this.jsonRequest("PUT", `/v1/computers/${encodeURIComponent(request.nodeId)}/status`, request),
    rotateCredential: (request: RotateCredentialRequest): Promise<NodeCredential> =>
      this.jsonRequest("POST", `/v1/computers/${encodeURIComponent(request.nodeId)}/credential`, request),
  };

  projects = {
    list: (request: ProjectListRequest = {}): Promise<ProjectListResponse> =>
      this.getQueryJson("/v1/projects", request),
    get: (request: ProjectReadRequest): Promise<ProjectReadResponse> =>
      this.getJson(`/v1/projects/${request.project_id}`),
    getById: (projectId: string): Promise<ProjectReadResponse> =>
      this.projects.get({ project_id: projectId }),
    create: (body: ProjectCreateRequest): Promise<ProjectCreateResponse> =>
      this.scopedJson("POST", "/v1/projects", body),
    patch: (request: ProjectPatchRequest): Promise<ProjectPatchResponse> =>
      this.jsonRequest("PATCH", `/v1/projects/${request.project_id}`, request),
    patchById: (projectId: string, patch: ProjectPatch): Promise<ProjectPatchResponse> =>
      this.projects.patch({ project_id: projectId, name: patch.name }),
    delete: (request: ProjectDeleteRequest): Promise<ProjectDeleteResponse> =>
      this.jsonRequest("DELETE", `/v1/projects/${request.project_id}`),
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
      this.getJson(`/v1/files/${encodeURIComponent(request.fileId)}`),
    content: (request: FileReadRequest): Promise<import("./types").FileDownloadResponse> =>
      this.getJson<import("./generated/app-protocol").FileContentResponse>(`/v1/files/${encodeURIComponent(request.fileId)}/content`).then(decodeFileContent),
    update: (request: FileUpdateRequest): Promise<FileUpdateResponse> => {
      const { fileId, ...body } = request;
      return this.jsonRequest("PATCH", `/v1/files/${encodeURIComponent(fileId)}`, body);
    },
    delete: (request: FileDeleteRequest): Promise<FileDeleteResponse> =>
      this.jsonRequest("DELETE", `/v1/files/${encodeURIComponent(request.fileId)}`),
  };

  fs = {
    gitCheckout: (request: import("./generated/app-protocol").GitCheckoutRequest): Promise<import("./generated/app-protocol").GitCheckoutResponse> =>
      this.jsonRequest("POST", "/v1/git/checkout/read", request),
    directory: {
      read: (query: FsDirectoryReadRequest = { path: null }): Promise<FsDirectoryReadResponse> =>
        this.getQueryJson("/v1/fs/directory", {
          path: query?.path ?? undefined,
          nodeId: query?.nodeId ?? undefined,
          wakeIfSleeping: query?.wakeIfSleeping ?? undefined,
        }),
      create: (body: FsDirectoryCreateRequest): Promise<FsDirectoryCreateResponse> =>
        this.scopedJson("POST", "/v1/fs/directory", body),
    },
  };

  memory = {
    list: (query?: MemoryFileListRequest): Promise<MemoryFileListResponse> =>
      this.getQueryJson("/v1/memory/files", query),
    get: (request: MemoryFileReadRequest): Promise<MemoryFileReadResponse> =>
      this.getQueryJson(`/v1/memory/files/${request.date}`, { nodeId: request.nodeId }),
    put: (request: MemoryFileWriteRequest): Promise<MemoryFileWriteResponse> =>
      this.scopedJson("PUT", `/v1/memory/files/${request.date}`, request),
    search: (
      query: MemorySearchRequest,
      options?: RequestControlOptions,
    ): Promise<MemorySearchResponse> =>
      this.getQueryJson("/v1/memory/search", query, options?.signal),
    getEntry: (request: MemoryGetRequest): Promise<MemoryGetResponse> =>
      this.getQueryJson(`/v1/memory/entries/${encodeURIComponent(request.memoryId)}`, { nodeId: request.nodeId }),
  };

  workspaceDocs = {
    info: (request: WorkspaceInfoRequest = {}): Promise<WorkspaceInfoResponse> =>
      this.getQueryJson("/v1/workspace/info", request),
    list: (request: AutomationProtocol.WorkspaceDocListRequest = {}): Promise<WorkspaceDocListResponse> =>
      this.getQueryJson("/v1/workspace/docs", request),
    get: (kind: WorkspaceDocKind, target: AutomationProtocol.WorkspaceDocListRequest = {}): Promise<WorkspaceDocReadResponse> =>
      this.getQueryJson(`/v1/workspace/docs/${kind}`, target),
    put: (kind: WorkspaceDocKind, request: DocUpdateRequest, target: AutomationProtocol.WorkspaceDocListRequest = {}): Promise<WorkspaceDocWriteResponse> =>
      this.http.request<WorkspaceDocWriteResponse>(this.urlWithQuery(`/v1/workspace/docs/${kind}`, target), {
        method: "PUT",
        body: JSON.stringify(request),
      }),
  };

  private readonly postGatewayRpc: GatewayRpcCall = (method, request) => {
    const path = method.replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`);
    return this.jsonRequest("POST", `/v1/${path}`, request);
  };

  automation = createAutomationRpc(this.postGatewayRpc);
  builtinJobs = createBuiltinJobRpc(this.postGatewayRpc);
  messageQueue = createMessageQueueRpc(this.postGatewayRpc);
  swarms = {
    ...createSwarmRpc(this.postGatewayRpc),
    listBoard: (request: AutomationProtocol.SwarmBoardListRequest) =>
      this.postGatewayRpc("swarm/board/list", request),
    switchMemberModel: (request: AutomationProtocol.SwarmMemberModelRequest) =>
      this.postGatewayRpc("swarm/member/model", request),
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
      if (options?.turnId) {
        query.set("turn_id", options.turnId);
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
    eventsForTurn: (
      sessionId: string,
      turnId: string,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
      afterEventId?: string,
    ): Promise<void> => this.observeTurnEvents(sessionId, turnId, onEvent, signal, afterEventId),
    startEvents: async (
      request: StartTurnRequest,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.start({
        ...request,
        clientRequestId: request.clientRequestId ?? createIdempotencyKey(),
      });
      await this.observeTurnEvents(request.sessionId, ack.turnId, onEvent, signal, undefined, true);
    },
    retryEvents: async (
      request: RetryTurnRequest,
      onEvent: (event: TimelineEvent) => void,
      signal?: AbortSignal,
    ): Promise<void> => {
      const ack = await this.turns.retry(request);
      await this.observeTurnEvents(request.sessionId, ack.turnId, onEvent, signal, undefined, true);
    },
  };

  private async observeTurnEvents(
    sessionId: string,
    turnId: string,
    onEvent: (event: TimelineEvent) => void,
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
        // Worker admission can precede the first projected event. These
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
    error: candidate.error,
  };
}

function isTerminalTimelineEvent(event: TimelineEvent): boolean {
  return event.event.type === "agent" && (event.event.data.payload.type === "turnCompleted" || event.event.data.payload.type === "turnFailed");
}
