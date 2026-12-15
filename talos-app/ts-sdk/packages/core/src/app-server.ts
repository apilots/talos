import { createTrajectoryClient } from "./trajectory";
import { createFilePreviewClient } from "./file-preview";
import { decodeFileContent } from "./file-content";
import type * as AppProtocol from "./generated/app-protocol";
import {
  GeneratedGatewayClient,
  createAgentRpc,
  createAgentProviderRpc,
  createAutomationRpc,
  createBuiltinJobRpc,
  createComputerRpc,
  createFileRpc,
  createFilePreviewRpc,
  createMessageQueueRpc,
  createPluginRpc,
  createPluginSourceRpc,
  createTrajectoryRpc,
  createProjectRpc,
  createSessionRpc,
  createSkillsRpc,
  createSwarmRpc,
  invokeGatewayRpc,
  type GatewayRpcCall,
} from "./generated/gateway-client";
import { decodeManagedWorkerResponse, type FileUploadOptions } from "./adapters";
import type {
  AuthLogoutResponse,
  AuthSessionClearResponse,
  AuthSessionReadResponse,
  ConfigDeleteResponse,
  ConfigPath,
  ConfigReloadResponse,
  ConfigResponse,
  ConfigValue,
  FileDeleteRequest,
  FileListRequest,
  FileListResponse,
  FileReadRequest,
  FileUploadData,
  FileUploadRequest,
  FileUploadResponse,
  FsDirectoryReadResponse,
  LlmConfig,
  MemoryFileListRequest,
  MemoryFileListResponse,
  ModelListResponse,
  ProfileReadResponse,
  ProjectCreateResponse,
  ProjectDeleteResponse,
  ProjectListResponse,
  ProjectPatch,
  ProjectPatchResponse,
  ProjectReadResponse,
  RecoverTimelineResponse,
  SessionActiveTurnResponse,
  SessionClearResponse,
  SessionCloseResponse,
  SessionCompactResponse,
  SessionDeleteResponse,
  SessionHistoryResponse,
  UserCurrentResponse,
  WorkspaceDocKind,
  WorkspaceDocListResponse,
  WorkspaceDocReadResponse,
  WorkspaceDocWriteResponse,
  WorkspaceInfoResponse,
} from "./types";

export type AppServerEventHandler = (
  event: AppProtocol.TimelineEvent,
) => void;

export type AppServerSubscriptionTerminatedHandler = (
  notification: AppProtocol.SubscriptionTerminatedNotification,
) => void;

export type AppServerAutomationChangedHandler = (
  notification: AppProtocol.AutomationChangedNotification,
) => void;

export type AppServerMessageQueueChangedHandler = (
  notification: AppProtocol.MessageQueueChangedNotification,
) => void;

export type AppServerActiveTurnChangedHandler = (
  notification: AppProtocol.SessionActiveTurnChangedNotification,
) => void;

export type AppServerErrorHandler = (error: Error) => void;

export interface AppServerRequestOptions {
  computerId?: string;
  actorCredentials?: AppProtocol.ActorCredentials | null;
}

export interface AppServerTransport {
  request<T>(
    method: AppProtocol.ClientMethod,
    params: unknown,
    options?: AppServerRequestOptions,
  ): Promise<T>;
  onEvent(handler: AppServerEventHandler): () => void;
  onActiveTurnChanged?(handler: AppServerActiveTurnChangedHandler): () => void;
  onAutomationChanged?(handler: AppServerAutomationChangedHandler): () => void;
  onMessageQueueChanged?(handler: AppServerMessageQueueChangedHandler): () => void;
  onSubscriptionTerminated?(handler: AppServerSubscriptionTerminatedHandler): () => void;
  onError?(handler: AppServerErrorHandler): () => void;
}

export class AppServerClient extends GeneratedGatewayClient {
  constructor(
    protected readonly transport: AppServerTransport,
    private readonly desktopStream?: import("./adapters").DesktopStreamAdapter,
  ) {
    super();
  }

  protected readonly call: GatewayRpcCall = (method, params) =>
    invokeGatewayRpc(this.transport, method, params);

  onEvent(handler: AppServerEventHandler): () => void {
    return this.transport.onEvent(handler);
  }

  onActiveTurnChanged(handler: AppServerActiveTurnChangedHandler): () => void {
    return this.transport.onActiveTurnChanged?.(handler) ?? (() => undefined);
  }

  onAutomationChanged(handler: AppServerAutomationChangedHandler): () => void {
    return this.transport.onAutomationChanged?.(handler) ?? (() => undefined);
  }

  onMessageQueueChanged(handler: AppServerMessageQueueChangedHandler): () => void {
    return this.transport.onMessageQueueChanged?.(handler) ?? (() => undefined);
  }

  onSubscriptionTerminated(handler: AppServerSubscriptionTerminatedHandler): () => void {
    return this.transport.onSubscriptionTerminated?.(handler) ?? (() => undefined);
  }

  onError(handler: AppServerErrorHandler): () => void {
    return this.transport.onError?.(handler) ?? (() => undefined);
  }

  files = {
    ...createFileRpc(this.call),
    preview: createFilePreviewClient(createFilePreviewRpc(this.call), (preview, path) => {
      if (!preview.resourceBaseUrl) {
        throw new Error("A resource URL adapter is required for this transport.");
      }
      return `${preview.resourceBaseUrl}${path.split("/").map(encodeURIComponent).join("/")}`;
    }),

    upload: async (
      request: FileUploadRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<FileUploadResponse> => {
      throwIfUploadAborted(options.signal);
      const totalBytes = data instanceof Blob ? data.size : data.byteLength;
      options.onProgress?.({ loadedBytes: 0, totalBytes });
      const bytes = data instanceof Blob ? new Uint8Array(await data.arrayBuffer()) : data;
      throwIfUploadAborted(options.signal);
      const response = await super.uploadFile({
        request,
        dataBase64: encodeBase64(bytes),
      });
      if (options.signal?.aborted) {
        try {
          await super.deleteFile({
            fileId: response.file.fileId,
          } satisfies FileDeleteRequest);
        } catch (cleanupError) {
          throw new Error("Cancelled file upload cleanup failed.", { cause: cleanupError });
        }
      }
      throwIfUploadAborted(options.signal);
      options.onProgress?.({ loadedBytes: totalBytes, totalBytes });
      return response;
    },
    list: (request: FileListRequest = {}): Promise<FileListResponse> =>
      super.listFiles(request),
    content: (request: FileReadRequest): Promise<import("./types").FileDownloadResponse> =>
      super.readFileContent(request).then(decodeFileContent),
  };

  override listModels(params: AppProtocol.ModelListRequest = {}): Promise<ModelListResponse> {
    return super.listModels(params);
  }

  configGet(path: ConfigPath = "llm", target: { nodeId?: string | null } = {}): Promise<ConfigResponse> {
    return super.getConfig({ path, ...target });
  }

  configUpdate(value: ConfigValue, target: { nodeId?: string | null } = {}): Promise<ConfigResponse> {
    return super.updateConfig({ value, ...target });
  }

  configDelete(path: ConfigPath, target: { nodeId?: string | null } = {}): Promise<ConfigDeleteResponse> {
    return super.deleteConfig({ path, ...target });
  }

  getLlmConfig(): Promise<ConfigResponse> {
    return this.configGet("llm");
  }

  updateLlmConfig(config: LlmConfig): Promise<ConfigResponse> {
    return this.configUpdate({ type: "llm", value: config });
  }

  configReload(target: { nodeId?: string | null } = {}): Promise<ConfigReloadResponse> {
    return super.reloadConfig(target);
  }

  /** Host settings and safe identity; enrollment returns no node credential. */
  readonly desktop = {
    open: (params: AppProtocol.DesktopOpenRequest) => this.openDesktop(params),
    connect: (grant: AppProtocol.DesktopViewGrant): WebSocket => {
      if (!this.desktopStream) throw new Error("Desktop media adapter is unavailable.");
      return this.desktopStream.connect(grant);
    },
    workerIdentity: () => super.desktopWorkerIdentity(),
    enrollWorker: (params: AppProtocol.DesktopWorkerEnrollParams) =>
      super.desktopWorkerEnroll(params),
  };

  authLogout(): Promise<AuthLogoutResponse> {
    return super.logout({});
  }

  getCloudLoginStatus(
    params: AppProtocol.CloudLoginStatusRequest,
  ): Promise<AppProtocol.CloudLoginStatusResponse> {
    return super.cloudLoginStatus(params);
  }

  override readAuthSession(): Promise<AuthSessionReadResponse> {
    return super.readAuthSession({});
  }

  override clearAuthSession(): Promise<AuthSessionClearResponse> {
    return super.clearAuthSession({});
  }

  getCurrentUser(): Promise<UserCurrentResponse> {
    return super.currentUser({});
  }

  override readProfile(params: AppProtocol.ProfileReadRequest = {}): Promise<ProfileReadResponse> {
    return super.readProfile(params);
  }

  override listPluginSources(
    params: AppProtocol.PluginSourceListRequest = {},
  ): Promise<AppProtocol.PluginSourceListResponse> {
    return super.listPluginSources(params);
  }

  override listMcpServers(
    params: AppProtocol.McpServerListRequest = {},
  ): Promise<AppProtocol.McpServerListResponse> {
    return super.listMcpServers(params);
  }

  override listSkills(
    params: AppProtocol.SkillsListRequest = { include_disabled: false },
  ): Promise<AppProtocol.SkillsListResponse> {
    return super.listSkills(params);
  }

  override refreshSkills(
    params: AppProtocol.SkillsRefreshRequest = {},
  ): Promise<AppProtocol.SkillsListResponse> {
    return super.refreshSkills(params);
  }

  getSessionById(sessionId: string): Promise<AppProtocol.SessionGetResponse> {
    return this.getSession({ sessionId });
  }

  deleteSessionById(sessionId: string): Promise<SessionDeleteResponse> {
    return this.deleteSession({ sessionId });
  }

  closeSessionById(sessionId: string): Promise<SessionCloseResponse> {
    return this.closeSession({ sessionId });
  }

  compactSessionById(sessionId: string): Promise<SessionCompactResponse> {
    return this.compactSession({ sessionId });
  }

  clearSessionById(sessionId: string): Promise<SessionClearResponse> {
    return this.clearSession({ sessionId });
  }

  getActiveTurnById(sessionId: string): Promise<SessionActiveTurnResponse> {
    return this.getActiveTurn({ sessionId });
  }

  getSessionHistoryById(sessionId: string): Promise<SessionHistoryResponse> {
    return this.getSessionHistory({ sessionId, cursor: null, limit: null });
  }

  recoverTimelineById(
    sessionId: string,
    afterEventId: string | null = null,
    replayLimit: number | null = null,
  ): Promise<RecoverTimelineResponse> {
    return this.recoverTimeline({
      sessionId,
      afterEventId,
      replayLimit,
    });
  }

  trajectory = createTrajectoryClient(createTrajectoryRpc(this.call));
  agentProviders = createAgentProviderRpc(this.call);
  agents = {
    ...createAgentRpc(this.call),
    list: (request: AppProtocol.AgentListRequest = {}) => super.listAgents(request),
  };

  computers = {
    ...createComputerRpc(this.call),
    readManagedWorker: () =>
      super.readManagedWorker({}).then(decodeManagedWorkerResponse),
    createManagedWorker: () =>
      super.createManagedWorker({}).then(decodeManagedWorkerResponse),
    startManagedWorker: (params: AppProtocol.ManagedWorkerActionRequest) =>
      super.startManagedWorker(params).then(decodeManagedWorkerResponse),
    stopManagedWorker: (params: AppProtocol.ManagedWorkerActionRequest) =>
      super.stopManagedWorker(params).then(decodeManagedWorkerResponse),
    resetManagedWorker: (params: AppProtocol.ManagedWorkerActionRequest) =>
      super.resetManagedWorker(params).then(decodeManagedWorkerResponse),
    deleteManagedWorker: (params: AppProtocol.DeleteManagedWorkerRequest) =>
      super.deleteManagedWorker(params).then(decodeManagedWorkerResponse),
    list: (params: AppProtocol.ComputerListRequest = {}) => super.listComputers(params),
  };

  override listProjects(params: AppProtocol.ProjectListRequest = {}): Promise<ProjectListResponse> {
    return super.listProjects(params);
  }

  getProjectById(projectId: string): Promise<ProjectReadResponse> {
    return this.getProject({ project_id: projectId });
  }

  createProjectFromFields(name: string, directory: string): Promise<ProjectCreateResponse> {
    return this.createProject({ name, directory });
  }

  patchProjectById(projectId: string, patch: ProjectPatch): Promise<ProjectPatchResponse> {
    return this.patchProject({ project_id: projectId, name: patch.name });
  }

  deleteProjectById(projectId: string): Promise<ProjectDeleteResponse> {
    return this.deleteProject({ project_id: projectId });
  }

  override readFsDirectory(
    params: AppProtocol.FsDirectoryReadRequest = { path: null },
  ): Promise<FsDirectoryReadResponse> {
    return super.readFsDirectory(params);
  }

  interruptTurnById(sessionId: string, turnId: string): Promise<AppProtocol.InterruptTurnResponse> {
    return this.interruptTurn({
      identity: { sessionId, turnId },
    });
  }

  sessions = createSessionRpc(this.call);
  projects = createProjectRpc(this.call);
  skills = createSkillsRpc(this.call);

  plugin = { ...createPluginRpc(this.call), sources: createPluginSourceRpc(this.call) };

  automation = createAutomationRpc(this.call);

  builtinJobs = createBuiltinJobRpc(this.call);

  messageQueue = createMessageQueueRpc(this.call);

  swarms = {
    ...createSwarmRpc(this.call),
    listBoard: (request: AppProtocol.SwarmBoardListRequest) =>
      this.call("swarm/board/list", request),
    switchMemberModel: (request: AppProtocol.SwarmMemberModelRequest) =>
      this.call("swarm/member/model", request),
  };

  subscribeEvents(
    params: AppProtocol.SubscribeTimelineRequest,
  ): Promise<AppProtocol.SubscribeTimelineResponse> {
    return super.subscribeTimeline(params);
  }

  unsubscribeEvents(subscriptionId: string): Promise<AppProtocol.EventUnsubscribeResponse> {
    return super.unsubscribeTimeline({ subscriptionId });
  }

  override listMemoryFiles(request: MemoryFileListRequest = {}): Promise<MemoryFileListResponse> {
    return super.listMemoryFiles(request);
  }

  override workspaceInfo(params: AppProtocol.WorkspaceInfoRequest = {}): Promise<WorkspaceInfoResponse> {
    return super.workspaceInfo(params);
  }

  override listWorkspaceDocs(
    params: AppProtocol.WorkspaceDocListRequest = {},
  ): Promise<WorkspaceDocListResponse> {
    return super.listWorkspaceDocs(params);
  }

  readWorkspaceDoc(
    kind: WorkspaceDocKind,
    target: AppProtocol.WorkspaceDocListRequest = {},
  ): Promise<WorkspaceDocReadResponse> {
    return super.readWorkspaceDocRequest({ kind, ...target });
  }

  writeWorkspaceDoc(
    kind: WorkspaceDocKind,
    content: string,
    expectedVersion: string | null,
    target: AppProtocol.WorkspaceDocListRequest = {},
  ): Promise<WorkspaceDocWriteResponse> {
    return super.writeWorkspaceDocRequest({
      kind,
      content,
      expected_version: expectedVersion ?? undefined,
      ...target,
    });
  }
}

function throwIfUploadAborted(signal: AbortSignal | undefined): void {
  if (!signal?.aborted) {
    return;
  }
  throw signal.reason instanceof Error
    ? signal.reason
    : new DOMException("The operation was aborted.", "AbortError");
}

function encodeBase64(data: Uint8Array): string {
  let binary = "";
  const chunkSize = 0x8000;
  for (let offset = 0; offset < data.length; offset += chunkSize) {
    binary += String.fromCharCode(...data.subarray(offset, offset + chunkSize));
  }
  return globalThis.btoa(binary);
}
