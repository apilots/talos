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
    swarms: client.swarms,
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
          conf: toProtocolSessionConf(request.conf),
          currentDirectory: toProtocolDirectoryPatch(request.currentDirectory),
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
    projects: {
      create: client.projects.create,
      patch: client.projects.patch,
      delete: client.projects.delete,
      list: (query = {}) => client.listProjects(query),
    },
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
        client.writeWorkspaceDoc(kind, request.content, expectedVersionToken(request), target),
    },
    skills: {
      read: client.skills.read,
      suggest: client.skills.suggest,
      list: (query) => client.listSkills(query),
    },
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
      start: async (request) => client.startTurn({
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

    const finish = () => {
      if (settled) {
        return;
      }
      settled = true;
      for (const cleanup of cleanupFns.splice(0)) {
        cleanup();
      }
      resolve();
    };

    const fail = (error: unknown) => {
      if (settled) {
        return;
      }
      settled = true;
      for (const cleanup of cleanupFns.splice(0)) {
        cleanup();
      }
      reject(error instanceof Error ? error : new Error("Desktop event subscription failed.", { cause: error }));
    };

    const cleanupSubscription = () => {
      if (!subscriptionId) {
        return;
      }
      const id = subscriptionId;
      subscriptionId = null;
      void client.unsubscribeEvents(id).catch(() => undefined);
    };
    cleanupFns.push(cleanupSubscription);

    if (signal?.aborted) {
      finish();
      return;
    }

    const abortHandler = () => finish();
    signal?.addEventListener("abort", abortHandler, { once: true });
    if (signal) {
      cleanupFns.push(() => signal.removeEventListener("abort", abortHandler));
    }

    const unsubscribe = client.onEvent((event) => {
      if (event.event.data.identity.sessionId !== sessionId) {
        return;
      }
      void Promise.resolve().then(() => { onEvent(event); }).catch(fail);
    });
    cleanupFns.push(unsubscribe);

    if (onActiveTurnChanged) {
      cleanupFns.push(client.onActiveTurnChanged((notice) => { if (notice.sessionId === sessionId) onActiveTurnChanged(notice); }));
    }
    if (onAutomationChanged) {
      cleanupFns.push(client.onAutomationChanged((notice) => { if (notice.sessionId === sessionId) onAutomationChanged(notice); }));
    }
    if (onMessageQueueChanged) {
      const unsubscribeQueueChanges = client.onMessageQueueChanged((notification) => {
        if (notification.sessionId === sessionId) {
          onMessageQueueChanged(notification);
        }
      });
      cleanupFns.push(unsubscribeQueueChanges);
    }

    const unsubscribeTerminated = client.onSubscriptionTerminated((notification) => {
      const matchesSubscription = subscriptionId
        ? notification.subscriptionId === subscriptionId
        : notification.sessionId === sessionId;
      if (!matchesSubscription) {
        return;
      }
      if (notification.reason === "completed") {
        finish();
        return;
      }
      fail(new TalosStreamTerminatedError(notification));
    });
    cleanupFns.push(unsubscribeTerminated);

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

function toProtocolDirectoryPatch(
  patch: SessionPatchRequest["currentDirectory"] | undefined | null,
): AppProtocol.OptionalCurrentDirectoryPatch | null {
  if (!patch) {
    return null;
  }
  return patch.type === "set"
    ? { type: "set", path: patch.path }
    : { type: "clear" };
}

function toProtocolSessionConf(
  conf: SessionPatchRequest["conf"] | undefined | null,
): AppProtocol.SessionConf | null {
  if (!conf) {
    return null;
  }
  return {
    modelSelection: conf.modelSelection,
    userPermissionMode: conf.userPermissionMode,
  };
}

function expectedVersionToken(request: DocUpdateRequest): string | null {
  return request.base_version.mode === "match" ? request.base_version.version_token : null;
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
