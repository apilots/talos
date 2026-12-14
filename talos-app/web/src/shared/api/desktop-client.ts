import { createElectronAppServerClient, getDesktopServerInfo, type DesktopRendererBridge } from "@talos/sdk-app-server/desktop";
import { TalosStreamTerminatedError } from "@talos/sdk-core";
import type {
  AppProtocol,
  DocUpdateRequest,
  SessionPatchRequest,
  SessionEventStreamOptions,
} from "@talos/sdk-core";

import type { TalosWebClient } from "./client";
import type { AppIconDesktopBridge } from "@/shared/app-icons/catalog";

type ProductDesktopBridge = DesktopRendererBridge & Partial<AppIconDesktopBridge>;

interface DesktopWindow {
  talos?: ProductDesktopBridge;
}

export function getDesktopBridge(): ProductDesktopBridge | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as DesktopWindow).talos;
}

export function isDesktopRuntime(): boolean {
  return getDesktopBridge() !== undefined;
}

export function createDesktopTalosClient(
  bridge: DesktopRendererBridge,
  getToken: () => string | null | undefined = () => undefined,
): TalosWebClient {
  const client = createElectronAppServerClient(bridge, {
    getActorCredentials: () => actorCredentialsFromToken(getToken()),
  });

  return {
    agents: client.agents,
    agentProviders: client.agentProviders,
    capabilities: { read: async () => (await getDesktopServerInfo(bridge)).capabilities },
    trajectory: client.trajectory,
    automation: client.automation,
    builtinJobs: client.builtinJobs,
    computers: client.computers,
    auth: {
      logout: () => client.authLogout().then(() => undefined),
    },
    user: {
      current: () => client.getCurrentUser(),
    },
    profile: {
      read: () => client.readProfile(),
    },
    llm: {
      get: (target = {}) => client.configGet("llm", target),
      update: (config, target = {}) => client.configUpdate({ type: "llm", value: config }, target),
    },
    config: {
      get: (path = "llm", target = {}) => client.configGet(path, target),
      update: (value, target = {}) => client.configUpdate(value, target),
    },
    models: {
      list: (target = {}) => client.listModels(target),
    },
    sessions: {
      get: client.sessions.get,
      close: client.sessions.close,
      delete: client.sessions.delete,
      compact: client.sessions.compact,
      clear: client.sessions.clear,
      fork: client.sessions.fork,
      activity: client.sessions.activity,
      subagents: client.sessions.subagents,
      history: client.sessions.history,
      list: (query) =>
        client.listSessions({
          nodeId: query?.nodeId,
          projectId: query?.projectId ?? null,
          limit: query?.limit ?? null,
          offset: query?.offset ?? null,
          ...(query?.includeAgentIdentity ? { includeAgentIdentity: true } : {}),
        }),
      patch: (request: SessionPatchRequest) =>
        client.patchSession({
          sessionId: request.sessionId,
          conf: request.conf ? {
            modelSelection: request.conf.modelSelection,
            userPermissionMode: request.conf.userPermissionMode,
          } : null,
          currentDirectory: request.currentDirectory
            ? request.currentDirectory.type === "set"
              ? { type: "set", path: request.currentDirectory.path }
              : { type: "clear" }
            : null,
          ...(request.pinned !== undefined ? { pinned: request.pinned } : {}),
        }),
      cancel: (request) =>
        client.interruptTurn(request),
      activeTurn: client.sessions.active_turn,
      recoverTimeline: (request) =>
        client.recoverTimeline({
          sessionId: request.sessionId,
          afterEventId: request.afterEventId ?? null,
          replayLimit: request.replayLimit ?? null,
        }),
    },
    messageQueue: client.messageQueue,
    projects: client.projects,
    files: { ...client.files, preview: {
      ...client.files.preview,
      resourceUrl: (preview, resourcePath = preview.entryPath) => `talos-preview://${preview.previewId}/${resourcePath.split("/").map(encodeURIComponent).join("/")}`,
    } },
    fs: {
      gitCheckout: (request) => client.readGitCheckout(request),
      directory: {
        read: (query) =>
          client.readFsDirectory({ ...query, path: query?.path ?? null }),
        create: (body) =>
          client.createFsDirectory(body),
      },
    },
    memory: {
      list: (query) => client.listMemoryFiles(query ?? {}),
      get: (request) => client.readMemoryFile(request),
      put: (request) =>
        client.writeMemoryFile(request),
      search: (query) => client.searchMemory(query),
      getEntry: (request) => client.getMemory(request),
    },
    workspaceDocs: {
      info: (target = {}) => client.workspaceInfo(target),
      get: (kind, target = {}) => client.readWorkspaceDoc(kind, target),
      put: (kind, request: DocUpdateRequest, target = {}) =>
        client.writeWorkspaceDoc(
          kind,
          request.content,
          request.base_version.mode === "match" ? request.base_version.version_token : null,
          target,
        ),
    },
    skills: client.skills,
    desktop: { open: client.desktop.open, connect: client.desktop.connect },
    browser: { operate: (request) => client.browser(request) },
    mcp: {
      import: (request) => client.importMcpServer(request),
      startAuthentication: (request) => client.startMcpAuthentication(request),
      readAuthentication: (request) => client.readMcpAuthentication(request),
      updateCredentials: (request) => client.updateMcpCredentials(request),
      list: (request) => client.listMcpServers(request),
    },
    plugin: client.plugin,
    turns: {
      start: (request) => client.startTurn({
        ...request, clientRequestId: request.clientRequestId ?? createClientRequestId(),
      }),
      retry: (request) => client.retryTurn(request),
      input: (request) => client.submitTurnInput(request),
      events: (sessionId, afterEventId, onEvent, signal, options) =>
        streamTimelineEvents(client, sessionId, afterEventId ?? null, onEvent, signal, options),
    },
  } satisfies TalosWebClient;
}

function streamTimelineEvents(
  client: ReturnType<typeof createElectronAppServerClient>,
  sessionId: string,
  sinceEventId: string | null,
  onEvent: (event: AppProtocol.TimelineEvent) => void,
  signal?: AbortSignal,
  options?: SessionEventStreamOptions,
): Promise<void> {
  const { persistent, onOpen, onMessageQueueChanged, onActiveTurnChanged, onAutomationChanged } = options ?? {};
  return new Promise((resolve, reject) => {
    let settled = false;
    let subscriptionId: string | null = null;
    const cleanupFns: Array<() => void> = [];

    const settle = (done: () => void) => {
      if (settled) return;
      settled = true;
      for (const cleanup of cleanupFns.splice(0)) cleanup();
      done();
    };
    const finish = () => settle(resolve);
    const fail = (error: unknown) => settle(() =>
      reject(error instanceof Error ? error : new Error("Desktop event subscription failed.", { cause: error })),
    );

    cleanupFns.push(() => {
      if (!subscriptionId) return;
      const id = subscriptionId;
      subscriptionId = null;
      void client.unsubscribeEvents(id).catch(() => undefined);
    });

    if (signal?.aborted) {
      finish();
      return;
    }

    if (signal) {
      const abortHandler = () => finish();
      signal.addEventListener("abort", abortHandler, { once: true });
      cleanupFns.push(() => signal.removeEventListener("abort", abortHandler));
    }

    cleanupFns.push(client.onEvent((event) => {
      if (event.event.data.identity.sessionId !== sessionId) return;
      void Promise.resolve().then(() => { onEvent(event); }).catch(fail);
    }));
    if (onActiveTurnChanged) {
      cleanupFns.push(client.onActiveTurnChanged((notice) => { if (notice.sessionId === sessionId) onActiveTurnChanged(notice); }));
    }
    if (onAutomationChanged) {
      cleanupFns.push(client.onAutomationChanged((notice) => { if (notice.sessionId === sessionId) onAutomationChanged(notice); }));
    }
    if (onMessageQueueChanged) {
      cleanupFns.push(client.onMessageQueueChanged((notice) => {
        if (notice.sessionId === sessionId) onMessageQueueChanged(notice);
      }));
    }

    cleanupFns.push(client.onSubscriptionTerminated((notification) => {
      const matches = subscriptionId
        ? notification.subscriptionId === subscriptionId
        : notification.sessionId === sessionId;
      if (!matches) return;
      if (notification.reason === "completed") finish();
      else fail(new TalosStreamTerminatedError(notification));
    }));

    void client.subscribeEvents({
      sessionId,
      turnId: null,
      sinceEventId,
      replayLimit: null,
      closeWhenIdle: !persistent,
      closeOnTerminal: !persistent,
    }).then((response) => {
      if (settled) {
        void client.unsubscribeEvents(response.subscriptionId).catch(() => undefined);
        return undefined;
      }
      subscriptionId = response.subscriptionId;
      return onOpen?.();
    }).catch(fail);
  });
}

function createClientRequestId(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return `desktop_${globalThis.crypto.randomUUID()}`;
  }
  return `desktop_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

export function actorCredentialsFromToken(token: string | null | undefined): AppProtocol.ActorCredentials | null {
  const trimmed = token?.trim();
  if (!trimmed) {
    return null;
  }
  return {
    credential: {
      type: "existing_session_token",
      token: trimmed,
    },
  };
}
