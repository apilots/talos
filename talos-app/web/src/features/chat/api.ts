import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import type {
  ModelSelection,
  AgentUserContent,
  AgentUserInput,
  ProjectInfo as ApiProjectInfo,
  RetryTurnRequest,
  StartTurnRequest,
  SessionEventStreamOptions,
  SessionPatchRequest,
  SubmitTurnInputRequest,
  SubmitTurnInputResponse,
  TimelineEvent,
  UserPermissionMode,
} from "@talos/sdk-browser";

import { getTalosClient } from "@/shared/api/client";
import { deriveProjectName, isUnboundProject } from "@/shared/types/domain";
import type { ProjectView } from "@/shared/types/ui";

const ACTIVE_TURN_RUNNING_CODE = AppProtocol.ErrorCode.ActiveTurnRunning;
const PROJECT_DELETE_CONFLICT_CODE = AppProtocol.ErrorCode.Conflict;

export function isActiveTurnRunningError(error: unknown) {
  return error instanceof TalosApiError && error.code === ACTIVE_TURN_RUNNING_CODE;
}

export function isSessionNotFound(error: unknown) {
  return error instanceof TalosApiError && (error.code === "resourceNotFound" || error.code === "sessionNotFound");
}

function mapProjectView(project: ApiProjectInfo): ProjectView {
  return {
    id: project.project_id,
    nodeId: project.nodeId,
    name: project.name,
    directory: project.directory,
    status: project.status,
    createdAt: project.created_at,
    updatedAt: project.updated_at,
    origin: "server",
    sessionCount: project.session_count,
  };
}

interface CreateProjectInput {
  name?: string;
  directory: string;
}

export async function listModels(nodeId?: string, agentId?: string, providerKind?: import("@talos/sdk-core").AppProtocol.AgentProviderKind) {
  const client = nodeId ? await getTalosClient({ nodeId, service: "models" }) : getTalosClient();
  return agentId || providerKind ? client.models.list({ agentId, providerKind }) : client.models.list();
}

export async function listProjects(nodeId: string) {
  const client = await getTalosClient({ nodeId, readOnly: "retainedProjects" });
  const response = await client.projects.list({ nodeId });
  return response.projects.map(mapProjectView);
}

export async function listSessions(nodeId?: string) {
  const response = await getTalosClient(nodeId).sessions.list();
  return response.sessions;
}

function readOnlyClient(sessionId: string, computerId?: string) {
  return getTalosClient(computerId ? { nodeId: computerId, readOnly: true } : { sessionId, readOnly: true });
}

export async function getSession(
  sessionId: string,
  computerId?: string,
  options: Pick<AppProtocol.SessionGetRequest, "includeAgentIdentity"> = {},
) {
  return (await readOnlyClient(sessionId, computerId)).sessions.get({
    sessionId,
    ...(options.includeAgentIdentity ? { includeAgentIdentity: true } : {}),
  });
}

export function generateSessionId() {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

interface InitialTurnOptions {
  skillSelection?: { name: string; path: string };
  nodeId?: string;
  gitPlacement?: StartTurnRequest["gitPlacement"];
  fileIds?: string[];
  modelSelection?: ModelSelection;
  project?: ProjectView;
  userPermissionMode?: UserPermissionMode;
}

type ComposerInputOptions = Omit<InitialTurnOptions, "project" | "gitPlacement">;

export function createTaloConversationTurnRequest(
  sessionId: string,
  text: string,
  options: ComposerInputOptions = {},
): StartTurnRequest {
  const content: AgentUserContent[] = [
    ...(options.skillSelection ? [{ type: "skillSelection" as const, ...options.skillSelection }] : []),
    ...(text ? [{ type: "text" as const, text }] : []),
    ...(options.fileIds ?? []).map((fileId) => ({ type: "file" as const, fileId })),
  ];
  const input: AgentUserInput = { content };
  return {
    sessionId, nodeId: options.nodeId, input,
    modelSelection: options.modelSelection ?? null,
    userPermissionMode: options.userPermissionMode ?? null,
    clientRequestId: null,
  };
}

export function createInitialTurnRequest(
  sessionId: string,
  text: string,
  options: InitialTurnOptions = {},
): StartTurnRequest {
  return {
    ...createTaloConversationTurnRequest(sessionId, text, options),
    nodeId: options.nodeId ?? options.project?.nodeId,
    ...(options.gitPlacement ? { gitPlacement: options.gitPlacement } : {}),
    projectId: options.project && !isUnboundProject(options.project.id) ? options.project.id : null,
    currentDirectory: null,
  };
}

export async function suggestSkills(query: string, limit = 8, nodeId?: string) {
  const client = nodeId ? await getTalosClient({ nodeId }) : getTalosClient();
  const response = await client.skills.suggest({ query, limit });
  return response.data;
}

export async function createProject(input: string | CreateProjectInput, nodeId?: string) {
  const directory = typeof input === "string" ? input : input.directory;
  const name = typeof input === "string" ? deriveProjectName(directory) : input.name?.trim() || deriveProjectName(directory);
  const client = nodeId ? await getTalosClient({ nodeId }) : getTalosClient();
  const response = await client.projects.create({
    name,
    directory,
  });
  return mapProjectView(response.project);
}

export async function readFsDirectory(path?: string | null, nodeId?: string) {
  const client = nodeId ? await getTalosClient({ nodeId }) : getTalosClient();
  const response = await client.fs.directory.read({ path: path ?? null, wakeIfSleeping: true });
  return response.directory;
}

export async function createFsDirectory(parent: string, name: string, nodeId?: string) {
  const client = nodeId ? await getTalosClient({ nodeId }) : getTalosClient();
  return client.fs.directory.create({ parent, name });
}

export async function deleteProject(projectId: string) {
  try {
    await getTalosClient().projects.delete({ project_id: projectId });
  } catch (error) {
    if (error instanceof TalosApiError && error.code === PROJECT_DELETE_CONFLICT_CODE) {
      throw new Error("PROJECT_DELETE_CONFLICT");
    }
    throw error;
  }
}

export async function updateProjectName(projectId: string, name: string) {
  const response = await getTalosClient().projects.patch({
    project_id: projectId,
    name,
  });
  return mapProjectView(response.project);
}

async function patchSession(
  sessionId: string,
  patch: Pick<SessionPatchRequest, "conf"> | { pinned: boolean } | { resetPermissionMode: true },
) {
  const request: SessionPatchRequest = {
    sessionId,
    conf: null,
    currentDirectory: null,
    ...patch,
  };
  return (await getTalosClient({ sessionId })).sessions.patch(request);
}

export async function updateSessionModel(sessionId: string, modelSelection: ModelSelection) {
  await patchSession(sessionId, {
    conf: { modelSelection, userPermissionMode: null },
  });
}

export async function updateSessionPermissionMode(
  sessionId: string,
  userPermissionMode: UserPermissionMode | null,
) {
  const response = await patchSession(sessionId, userPermissionMode === null
    ? { resetPermissionMode: true }
    : { conf: { modelSelection: null, userPermissionMode } });
  return response.session;
}

export async function updateSessionPinned(sessionId: string, pinned: boolean) {
  const response = await patchSession(sessionId, { pinned });
  return response.session;
}

export async function submitTurnInput(
  request: SubmitTurnInputRequest,
): Promise<SubmitTurnInputResponse> {
  return (await getTalosClient({ sessionId: request.identity.sessionId })).turns.input(request);
}

export async function deleteSession(sessionId: string) {
  await (await getTalosClient({ sessionId })).sessions.delete({ sessionId });
}

export async function cancelActiveTurn(sessionId: string, turnId: string) {
  await (await getTalosClient({ sessionId })).sessions.cancel({
    identity: { sessionId, turnId },
  });
}

export async function compactSession(sessionId: string) {
  const response = await (await getTalosClient({ sessionId })).sessions.compact({ sessionId });
  return response.session;
}

export async function clearSession(sessionId: string) {
  const response = await (await getTalosClient({ sessionId })).sessions.clear({ sessionId });
  return response.session;
}

export async function getActiveTurn(sessionId: string, computerId?: string) {
  return (await readOnlyClient(sessionId, computerId)).sessions.activeTurn({ sessionId });
}

export async function getSessionHistory(sessionId: string, computerId?: string, cursor: string | null = null) {
  const client = await readOnlyClient(sessionId, computerId);
  return client.sessions.history({ sessionId, cursor, limit: 20, sort: "desc" });
}

async function runTurnWithAck(
  clientPromise: ReturnType<typeof getTalosClient>,
  execute: (client: Awaited<ReturnType<typeof getTalosClient>>) => Promise<{ messageId?: string | null; turnId: string }>,
  ackLabel: string,
  onAcceptedMessageId?: (messageId: string) => void,
): Promise<string> {
  const client = await clientPromise;
  const ack = await execute(client);
  if (!ack.messageId) {
    throw new Error(`${ackLabel} ack did not include messageId: ${ack.turnId}`);
  }
  onAcceptedMessageId?.(ack.messageId);
  return ack.messageId;
}

export async function startTimelineTurn(
  request: StartTurnRequest,
  onAcceptedMessageId?: (messageId: string) => void,
): Promise<string> {
  // The Composer supplies a Computer only for the initial Turn of a new chat.
  return runTurnWithAck(
    getTalosClient(request.nodeId ? { nodeId: request.nodeId } : { sessionId: request.sessionId }),
    (client) => client.turns.start(request),
    "Message",
    onAcceptedMessageId,
  );
}

export async function retryTimelineTurn(
  request: RetryTurnRequest,
  onAcceptedMessageId?: (messageId: string) => void,
): Promise<string> {
  return runTurnWithAck(
    getTalosClient({ sessionId: request.sessionId }),
    (client) => client.turns.retry(request),
    "Retry",
    onAcceptedMessageId,
  );
}

export async function subscribeTimelineEvents(
  sessionId: string,
  onEvent: (event: TimelineEvent) => void,
  signal?: AbortSignal,
  afterEventId?: string,
  options?: SessionEventStreamOptions,
  computerId?: string,
) {
  return (await getTalosClient(computerId ? { nodeId: computerId, readOnly: true } : { sessionId, readOnly: true })).turns.events(
    sessionId,
    afterEventId,
    onEvent,
    signal,
    { ...options, persistent: true },
  );
}
