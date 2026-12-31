import { createSwarmClient } from "./swarm";
import { createTrajectoryClient } from "./trajectory";
import { createFilePreviewClient } from "./file-preview";
import { decodeFileContent } from "./file-content";
import type * as AppProtocol from "./generated/app-protocol";
import {
  GeneratedGatewayClient,
  createAgentRpc,
  createAgentProviderRpc,
  createAgentTeamRpc,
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
  invokeGatewayRpc,
  type GatewayRpcCall,
} from "./generated/gateway-client";
import type { FileUploadOptions } from "./adapters";
import type { FileDownloadResponse, FileUploadData } from "./types";

export type AppServerEventHandler = (
  event: AppProtocol.TimelineEvent,
  subscriptionId: string,
) => void;

export type AppServerSubscriptionTerminatedHandler = (
  notification: AppProtocol.SubscriptionTerminatedNotification,
) => void;

export type AppServerAutomationChangedHandler = (
  notification: AppProtocol.SubscribedAutomationChanged,
) => void;

export type AppServerMessageQueueChangedHandler = (
  notification: AppProtocol.SubscribedMessageQueueChanged,
) => void;

export type AppServerActiveTurnChangedHandler = (
  notification: AppProtocol.SubscribedActiveTurnChanged,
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
      request: AppProtocol.FileUploadRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<AppProtocol.FileUploadResponse> => {
      const { dataBase64, totalBytes } = await prepareBase64Upload(data, options);
      const response = await super.uploadFile({
        request,
        dataBase64,
      });
      if (options.signal?.aborted) {
        try {
          await super.deleteFile({
            fileId: response.file.fileId,
          } satisfies AppProtocol.FileDeleteRequest);
        } catch (cleanupError) {
          throw new Error("Cancelled file upload cleanup failed.", { cause: cleanupError });
        }
      }
      throwIfUploadAborted(options.signal);
      options.onProgress?.({ loadedBytes: totalBytes, totalBytes });
      return response;
    },
    content: (request: AppProtocol.FileReadRequest): Promise<FileDownloadResponse> =>
      super.readFileContent(request).then(decodeFileContent),
  };

  swarm = createSwarmClient((method, params) => this.call(method, params));

  artifacts = {
    publish: async (
      request: AppProtocol.ArtifactPublishRequest,
      data: FileUploadData,
      options: FileUploadOptions = {},
    ): Promise<AppProtocol.ArtifactPublishResponse> => {
      const { dataBase64, totalBytes } = await prepareBase64Upload(data, options);
      const response = await this.call("artifact/publish", {
        request,
        dataBase64,
      });
      throwIfUploadAborted(options.signal);
      options.onProgress?.({ loadedBytes: totalBytes, totalBytes });
      return response;
    },
    list: (
      request: Partial<AppProtocol.ArtifactListRequest> = {},
    ): Promise<AppProtocol.ArtifactListResponse> =>
      this.call("artifact/list", {
        ...request,
        withoutProject: request.withoutProject ?? false,
      }),
  };

  configGet(path: AppProtocol.ConfigPath = "llm", target: { nodeId?: string | null } = {}): Promise<AppProtocol.ConfigResponse> {
    return super.getConfig({ path, ...target });
  }

  configUpdate(value: AppProtocol.ConfigValue, target: { nodeId?: string | null } = {}): Promise<AppProtocol.ConfigResponse> {
    return super.updateConfig({ value, ...target });
  }

  configDelete(path: AppProtocol.ConfigPath, target: { nodeId?: string | null } = {}): Promise<AppProtocol.ConfigDeleteResponse> {
    return super.deleteConfig({ path, ...target });
  }

  getLlmConfig(): Promise<AppProtocol.ConfigResponse> {
    return this.configGet("llm");
  }

  updateLlmConfig(config: AppProtocol.LlmConfig): Promise<AppProtocol.ConfigResponse> {
    return this.configUpdate({ type: "llm", value: config });
  }

  configReload(target: { nodeId?: string | null } = {}): Promise<AppProtocol.ConfigReloadResponse> {
    return super.reloadConfig(target);
  }

  /** Host settings and safe identity; enrollment returns no node credential. */
  readonly desktop = {
    open: (params: AppProtocol.DesktopOpenRequest) => this.openDesktop(params),
    connect: (grant: AppProtocol.DesktopViewGrant): WebSocket => {
      if (!this.desktopStream) throw new Error("Desktop media adapter is unavailable.");
      return this.desktopStream.connect(grant);
    },
    computerIdentity: () => super.desktopComputerIdentity(),
    enrollComputer: (params: AppProtocol.DesktopComputerEnrollParams) =>
      super.desktopComputerEnroll(params),
  };

  authLogout(): Promise<AppProtocol.AuthLogoutResponse> {
    return super.logout({});
  }

  getCloudLoginStatus(
    params: AppProtocol.CloudLoginStatusRequest,
  ): Promise<AppProtocol.CloudLoginStatusResponse> {
    return super.cloudLoginStatus(params);
  }

  getCurrentUser(): Promise<AppProtocol.UserCurrentResponse> {
    return super.currentUser({});
  }

  getSessionById(sessionId: string): Promise<AppProtocol.SessionGetResponse> {
    return this.getSession({ sessionId });
  }

  deleteSessionById(sessionId: string): Promise<AppProtocol.SessionDeleteResponse> {
    return this.deleteSession({ sessionId });
  }

  closeSessionById(sessionId: string): Promise<AppProtocol.SessionCloseResponse> {
    return this.closeSession({ sessionId });
  }

  compactSessionById(sessionId: string): Promise<AppProtocol.SessionCompactResponse> {
    return this.compactSession({ sessionId });
  }

  clearSessionById(sessionId: string): Promise<AppProtocol.SessionClearResponse> {
    return this.clearSession({ sessionId });
  }

  getActiveTurnById(sessionId: string): Promise<AppProtocol.SessionActiveTurnResponse> {
    return this.getActiveTurn({ sessionId });
  }

  getSessionHistoryById(sessionId: string): Promise<AppProtocol.SessionHistoryResponse> {
    return this.getSessionHistory({ sessionId, cursor: null, limit: null });
  }

  recoverTimelineById(
    sessionId: string,
    afterEventId: string | null = null,
    replayLimit: number | null = null,
  ): Promise<AppProtocol.RecoverTimelineResponse> {
    return this.recoverTimeline({
      sessionId,
      afterEventId,
      replayLimit,
    });
  }

  trajectory = createTrajectoryClient(createTrajectoryRpc(this.call));
  agentProviders = createAgentProviderRpc(this.call);
  agentTeams = createAgentTeamRpc(this.call);
  agents = createAgentRpc(this.call);

  computers = createComputerRpc(this.call);

  getProjectById(projectId: string): Promise<AppProtocol.ProjectReadResponse> {
    return this.getProject({ project_id: projectId });
  }

  createProjectFromFields(name: string, directory: string): Promise<AppProtocol.ProjectCreateResponse> {
    return this.createProject({ name, directory });
  }

  patchProjectById(projectId: string, patch: AppProtocol.ProjectPatch): Promise<AppProtocol.ProjectPatchResponse> {
    return this.patchProject({ project_id: projectId, name: patch.name });
  }

  deleteProjectById(projectId: string): Promise<AppProtocol.ProjectDeleteResponse> {
    return this.deleteProject({ project_id: projectId });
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

  subscribeEvents(
    params: AppProtocol.SubscribeTimelineRequest,
  ): Promise<AppProtocol.SubscribeTimelineResponse> {
    return super.subscribeTimeline(params);
  }

  unsubscribeEvents(subscriptionId: string): Promise<AppProtocol.EventUnsubscribeResponse> {
    return super.unsubscribeTimeline({ subscriptionId });
  }

  readWorkspaceDoc(
    kind: AppProtocol.WorkspaceDocKind,
    target: AppProtocol.WorkspaceDocListRequest = {},
  ): Promise<AppProtocol.WorkspaceDocReadResponse> {
    return super.readWorkspaceDocRequest({ kind, ...target });
  }

  writeWorkspaceDoc(
    kind: AppProtocol.WorkspaceDocKind,
    content: string,
    expectedVersion: string | null,
    target: AppProtocol.WorkspaceDocListRequest = {},
  ): Promise<AppProtocol.WorkspaceDocWriteResponse> {
    return super.writeWorkspaceDocRequest({
      kind,
      content,
      expected_version: expectedVersion ?? undefined,
      ...target,
    });
  }
}

async function prepareBase64Upload(
  data: FileUploadData,
  options: FileUploadOptions,
): Promise<{ dataBase64: string; totalBytes: number }> {
  throwIfUploadAborted(options.signal);
  const totalBytes = data instanceof Blob ? data.size : data.byteLength;
  options.onProgress?.({ loadedBytes: 0, totalBytes });
  const bytes = data instanceof Blob ? new Uint8Array(await data.arrayBuffer()) : data;
  throwIfUploadAborted(options.signal);
  return { dataBase64: encodeBase64(bytes), totalBytes };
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
