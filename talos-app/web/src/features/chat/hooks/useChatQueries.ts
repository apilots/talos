import { useRef } from "react";
import { skipToken, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { retrySessionRead } from "../session-read";
import type { ModelSelection, SessionInfo, UserActionResponse, UserPermissionMode, SessionHistoryResponse } from "@talos/sdk-browser";

import {
  cancelActiveTurn, getActiveTurn, submitTurnInput,
  clearSession, compactSession, deleteSession, getSession, listSessions,
  createProject, deleteProject, listProjects, updateProjectName,
  listModels, updateSessionModel, updateSessionPermissionMode,
} from "../api";
import { type SessionDetail } from "@/shared/api/computer-queries";
import { chatKeys, invalidateSessionsQueries, useConnectionKey } from "./chat-query-keys";
import { bumpSessionGeneration, sessionGenerationScopeKey } from "./rowIdentityLedger";
export { chatKeys, useConnectionKey } from "./chat-query-keys";
export { useSessionHistoryQuery } from "./useSessionHistoryQuery";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { useSelectedComputerId, useEnvironmentKey, useProductScope } from "@/features/computers";
import { normalizeProjects } from "@/shared/store/ui-slice";
import { isProjectRemovalPending } from "@/shared/types/domain";
import type { ProjectView } from "@/shared/types/ui";

export function useModelsQuery(nodeId?: string, agentId?: string, providerKind?: import("@talos/sdk-core").AppProtocol.AgentProviderKind) {
  const selected = useSelectedComputerId();
  const scope = useProductScope();
  const target = nodeId ?? selected;
  return useQuery({
    queryKey: [...chatKeys.models(JSON.stringify([scope, target])), { agentId, providerKind }],
    queryFn: () => listModels(target, agentId, providerKind),
    enabled: Boolean(target),
    staleTime: 60_000,
  });
}

export function useSessionsQuery(available = true) {
  const nodeId = useSelectedComputerId();
  const scope = useProductScope();
  const query = useQuery({
    queryKey: chatKeys.sessions(JSON.stringify([scope, nodeId])),
    queryFn: available && nodeId ? () => listSessions(nodeId) : skipToken,
    refetchInterval: 5_000,
  });

  const data = [...(query.data ?? [])].sort(
    (left, right) => right.lastActivity - left.lastActivity,
  );

  return {
    ...query,
    data,
  };
}

export function useProjectsQuery(nodeId?: string, available?: boolean, view: "selection" | "sidebar" = "selection") {
  const selected = useSelectedComputerId();
  const target = nodeId ?? selected;
  const scope = useProductScope();
  return useQuery({
    queryKey: chatKeys.projects(JSON.stringify([scope, target])),
    queryFn: available !== false && target ? () => listProjects(target) : skipToken,
    select: projects => view === "sidebar" ? projects : projects.filter(project => !isProjectRemovalPending(project)),
    // A local Computer may still be registering when it first appears.
    refetchInterval: query => available && isServiceUnavailable(query.state.error) ? 5_000 : false,
  });
}

export function useProjectsView(nodeId?: string, available?: boolean, view: "selection" | "sidebar" = "selection") {
  const query = useProjectsQuery(nodeId, available, view);
  const activeProjectId = useAppStore((state) => state.activeProjectId);
  const setActiveProjectId = useAppStore((state) => state.setActiveProjectId);
  const projects = normalizeProjects(query.data);

  return {
    ...query,
    activeProjectId,
    projects,
    setActiveProjectId,
  };
}

export function useSessionQuery(sessionId: string, enabled = true, { includeAgentIdentity }: { includeAgentIdentity?: boolean } = {}) {
  const connectionKey = useConnectionKey();
  const computerId = sessionRouteComputer(sessionId);
  const opened = useRef<string | undefined>(undefined);
  // Only the first read of a visit and explicit retries may wake the Computer.
  function readDetail() {
    const visit = JSON.stringify([connectionKey, computerId, sessionId]);
    const passive = !enabled || opened.current === visit;
    opened.current = visit;
    return getSession(sessionId, computerId, { includeAgentIdentity, passive });
  }
  const query = useQuery({
    queryKey: includeAgentIdentity
      ? chatKeys.conversation(connectionKey, sessionId)
      : chatKeys.session(connectionKey, sessionId, computerId),
    queryFn: readDetail,
    refetchOnWindowFocus: false,
    // A bound Agent has no stored Session until the first Turn.
    retry: retrySessionRead,
    refetchOnReconnect: false,
    select: detail => detail.session,
    enabled: Boolean(sessionId) && enabled,
  });
  return {
    ...query,
    refetch: () => {
      opened.current = undefined;
      return query.refetch();
    },
  };
}

export function useActiveTurnQuery(sessionId: string, enabled = true, computerId = sessionRouteComputer(sessionId)) {
  const observationConnected = useAppStore(state => state.streams[sessionId]?.observationConnected ?? false);
  const connectionKey = useConnectionKey();
  return useQuery({
    queryKey: chatKeys.activeTurn(connectionKey, sessionId, computerId),
    queryFn: () => getActiveTurn(sessionId, computerId),
    enabled: Boolean(sessionId) && enabled,
    // Poll only while incremental Session observation is unavailable.
    refetchInterval: observationConnected ? false : 4_000,
  });
}

export function useCreateProjectMutation(computerId?: string) {
  const scope = useProductScope();
  const selectedNodeId = useSelectedComputerId();
  const nodeId = computerId ?? selectedNodeId;
  const connectionKey = JSON.stringify([scope, nodeId]);
  const queryClient = useQueryClient();
  const setActiveProjectId = useAppStore((state) => state.setActiveProjectId);
  return useMutation({
    mutationFn: (input: Parameters<typeof createProject>[0]) => createProject(input, nodeId),
    onSuccess: async (project) => {
      const state = useAppStore.getState();
      if (computerId === undefined && connectionScope(state.connection) === scope && state.selectedComputers[scope] === nodeId && state.activeProjectId === normalizeProjects()[0].id) setActiveProjectId(project.id);
      queryClient.setQueryData<ProjectView[]>(chatKeys.projects(connectionKey), (current) =>
        normalizeProjects([...(current ?? []), project]),
      );
      await queryClient.invalidateQueries({ queryKey: chatKeys.projects(connectionKey) });
    },
  });
}

export function useDeleteProjectMutation() {
  const connectionKey = useEnvironmentKey();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: deleteProject,
    onSuccess: (_, projectId) => {
      queryClient.setQueriesData<ProjectView[]>(
        { queryKey: ["talos"], predicate: (query) => query.queryKey.includes("projects") && query.queryKey.includes(connectionKey) },
        (current) => current?.filter((project) => project.id !== projectId),
      );
      void queryClient.invalidateQueries({ queryKey: chatKeys.projects(connectionKey) });
    },
  });
}

export function useUpdateProjectNameMutation() {
  const connectionKey = useEnvironmentKey();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ projectId, name }: { projectId: string; name: string }) =>
      updateProjectName(projectId, name),
    onSuccess: async (project) => {
      queryClient.setQueryData<ProjectView[]>(chatKeys.projects(connectionKey), (current) =>
        normalizeProjects([...(current ?? []), project]),
      );
      await queryClient.invalidateQueries({ queryKey: chatKeys.projects(connectionKey) });
    },
  });
}

export function useUpdateSessionModelMutation(sessionId: string) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  const sessionKey = chatKeys.conversation(connectionKey, sessionId);
  const mutationKey = ["session-model", connectionKey, sessionId] as const;
  return useMutation({
    mutationKey,
    scope: { id: `session-model:${connectionKey}:${sessionId}` },
    mutationFn: (modelSelection) => updateSessionModel(sessionId, modelSelection),
    onMutate: async (modelSelection: ModelSelection) => {
      await queryClient.cancelQueries({ queryKey: sessionKey });
      const previousSession = queryClient.getQueryData<SessionDetail>(sessionKey);
      queryClient.setQueryData<SessionDetail>(sessionKey, (current) =>
        current ? { ...current, session: { ...current.session, modelSelection } } : current,
      );
      return { previousSession };
    },
    onError: (_error, modelSelection, context) => {
      if (context?.previousSession) {
        queryClient.setQueryData<SessionDetail>(sessionKey, (current) => {
          const currentSelection = current?.session.modelSelection;
          const failedSelectionIsCurrent =
            currentSelection?.modelRef.provider === modelSelection.modelRef.provider &&
            currentSelection.modelRef.id === modelSelection.modelRef.id &&
            currentSelection.reasoningEffort === modelSelection.reasoningEffort &&
            JSON.stringify(currentSelection.agentOptions) === JSON.stringify(modelSelection.agentOptions);
          return failedSelectionIsCurrent ? context.previousSession : current;
        });
      }
    },
    onSettled: async () => {
      if (queryClient.isMutating({ mutationKey }) > 1) {
        return;
      }
      await invalidateSessionsQueries(queryClient);
      await queryClient.invalidateQueries({ queryKey: sessionKey });
    },
  });
}

export function useUpdateSessionPermissionModeMutation(sessionId: string) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (mode: UserPermissionMode | null) => updateSessionPermissionMode(sessionId, mode),
    onSuccess: (session) => {
      queryClient.setQueryData<SessionDetail>(
        chatKeys.conversation(connectionKey, sessionId),
        current => current && { ...current, session: { ...current.session, ...session } },
      );
    },
  });
}

export function useSubmitUserActionMutation(sessionId: string) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: { turnId: string; actionId: string; response: UserActionResponse }) =>
      submitTurnInput({
        identity: { sessionId, turnId: request.turnId },
        input: {
          type: "userActionResponse",
          actionId: request.actionId,
          response: request.response,
        },
        clientRequestId: null,
      }),
    onSuccess: async (_, request) => {
      const state = useAppStore.getState();
      const pending = state.streams[sessionId]?.pendingUserAction;
      if (pending?.actionId === request.actionId) {
        state.setPendingUserAction(sessionId, {
          ...pending,
          state: "resuming",
        });
      }
      await queryClient.invalidateQueries({
        queryKey: chatKeys.activeTurn(connectionKey, sessionId),
      });
    },
  });
}

export function useDeleteSessionMutation() {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: deleteSession,
    onSuccess: (_, sessionId) => {
      queryClient.setQueriesData<SessionInfo[]>(
        { queryKey: ["talos"], predicate: (query) => query.queryKey.includes("sessions") },
        (current) => current?.filter((session) => session.id !== sessionId),
      );
      queryClient.removeQueries({ queryKey: chatKeys.session(connectionKey, sessionId) });
      queryClient.removeQueries({ queryKey: chatKeys.sessionHistory(connectionKey, sessionId) });
      queryClient.removeQueries({ queryKey: chatKeys.activeTurn(connectionKey, sessionId) });
      void invalidateSessionsQueries(queryClient);
    },
  });
}

export function useSessionActions(sessionId: string, onHistoryCleared?: () => void) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();
  const applySessionResult = async (session: SessionInfo) => {
    queryClient.setQueryData<SessionDetail>(
      chatKeys.conversation(connectionKey, sessionId),
      current => current && { ...current, session: { ...current.session, ...session } },
    );
    await invalidateSessionsQueries(queryClient);
  };
  return {
    cancelTurn: useMutation({
      mutationFn: (turnId: string) => cancelActiveTurn(sessionId, turnId),
      onSuccess: async () => {
        await invalidateSessionsQueries(queryClient);
      },
    }),
    compact: useMutation({
      mutationFn: () => compactSession(sessionId),
      onSuccess: applySessionResult,
    }),
    clear: useMutation({
      mutationFn: () => clearSession(sessionId),
      onSuccess: async session => {
        const historyKey = chatKeys.sessionHistory(connectionKey, sessionId);
        await queryClient.cancelQueries({ queryKey: historyKey });
        const nextGeneration = bumpSessionGeneration(sessionGenerationScopeKey(connectionKey, sessionId, sessionRouteComputer(sessionId)));
        onHistoryCleared?.();
        useAppStore.getState().resetStream(sessionId, { clearIdentities: true, historyGeneration: nextGeneration });
        queryClient.setQueryData<SessionHistoryResponse>(historyKey, { data: [], nextCursor: null, lastStableEventId: null });
        queryClient.setQueryData(chatKeys.activeTurn(connectionKey, sessionId), { activeTurn: null, lastCompletedEventSeq: 0, latestEventId: null });
        await applySessionResult(session);
      },
    }),
  };
}
