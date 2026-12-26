import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { useLocation, useNavigate } from "react-router-dom";

import {
  useDeleteProjectMutation,
  useDeleteSessionMutation,
  useProjectsView,
  useUpdateProjectNameMutation,
} from "../hooks/useChatQueries";
import { useSidebarSessions } from "../hooks/useSidebarSessions";
import { useToggleSessionPinMutation } from "../hooks/useToggleSessionPinMutation";
import { useLogout } from "@/features/auth";
import { useAppStore } from "@/shared/store/app-store";
import { getEffectiveSessionStatus, isProjectRemovalPending, isUnboundProject } from "@/shared/types/domain";
import { Sidebar } from "@/widgets/sidebar/Sidebar";
import type { SidebarProjectGroup } from "@/widgets/sidebar/SidebarProjectSection";
import type { SidebarSessionItem } from "@/widgets/sidebar/SidebarSessionRow";
import { sessionPath } from "@/shared/api/session-route";

export function SidebarContainer({ computer, computerEntry }: { computer?: import("@talos/sdk-core").AppProtocol.NodeInfo; computerEntry?: ReactNode } = {}) {
  const { t } = useTranslation(["errors", "common"]);
  const location = useLocation();
  const navigate = useNavigate();
  const connection = useAppStore((state) => state.connection);
  const handleLogout = useLogout();
  const aliases = useAppStore((state) => state.sessionAliases);
  const statuses = useAppStore((state) => state.transientStatuses);
  const streams = useAppStore((state) => state.streams);
  const deleteSessionAlias = useAppStore((state) => state.deleteSessionAlias);
  const resetStream = useAppStore((state) => state.resetStream);
  const setSessionStatus = useAppStore((state) => state.setSessionStatus);
  const available = computer?.available !== false;

  const deleteSession = useDeleteSessionMutation();
  const toggleSessionPin = useToggleSessionPinMutation();
  const [pendingPinSessionIds, setPendingPinSessionIds] = useState<Set<string>>(() => new Set());
  const deleteProject = useDeleteProjectMutation();
  const updateProjectName = useUpdateProjectNameMutation();
  const projectsView = useProjectsView(undefined, available, "sidebar");
  const projects = projectsView.projects;
  const [open, setOpen] = useState<string[]>([]);
  const sessionsQuery = useSidebarSessions(available, open.filter(id => projects.some(project => project.id === id && !isProjectRemovalPending(project))));
  const loadError = sessionsQuery.error ?? projectsView.error;
  const workspaceError = !available || loadError ? (
    <div role="alert" className="px-3 py-2 text-xs text-danger">
      {!available || isServiceUnavailable(loadError)
        ? t("errors:workspaceOffline")
        : userVisibleErrorMessage(loadError, t("errors:workspaceLoadFailed"))}
      {available && (
        <button type="button" className="ml-2 underline disabled:opacity-50"
          disabled={sessionsQuery.isFetching || projectsView.isFetching}
          onClick={() => {
            void sessionsQuery.refetch();
            void projectsView.refetch();
          }}>
          {t("common:retryNow")}
        </button>
      )}
    </div>
  ) : null;

  const sessions = sessionsQuery.data ?? [];
  const threads: SidebarSessionItem[] = sessions.map((session) => {
    const sessionId = session.id;
    return {
      id: sessionId,
      label: aliases[sessionId] ?? session.title,
      // Only the selected Session has an event observer. Background rows use
      // the server list snapshot, never its abandoned live-response cache.
      status: location.pathname === `/sessions/${sessionId}`
        ? getEffectiveSessionStatus(statuses[sessionId], streams[sessionId])
        : session.hasActiveTurn ? "running" : "done",
      model: session.modelSelection.modelRef.id,
      projectId: session.projectId ?? null,
      pinned: Boolean(session.pinned),
      lastActivityAt: session.lastActivity,
      createdAt: session.createdAt,
    };
  });
  const pinnedSessions = threads.filter((thread) => thread.pinned);
  const unpinnedThreads = threads.filter((thread) => !thread.pinned);
  const projectIds = new Set(projects.map((project) => project.id));
  const chats = unpinnedThreads.filter(
    (thread) =>
      isUnboundProject(thread.projectId) ||
      (thread.projectId !== null && thread.projectId !== undefined && !projectIds.has(thread.projectId)),
  );
  const projectGroups: SidebarProjectGroup[] = projects
    .filter((project) => !isUnboundProject(project.id))
    .map((project) => ({
      project,
      expanded: open.includes(project.id),
      loadNext: sessionsQuery.next.get(project.id),
      retry: sessionsQuery.retry.get(project.id),
      onOpenChange: (expanded) => setOpen(ids => expanded ? [...new Set([...ids, project.id])] : ids.filter(id => id !== project.id)),
      sessions: unpinnedThreads.filter((thread) => thread.projectId === project.id),
    }));

  return (
    <Sidebar
      computer={computer}
      computerEntry={computerEntry}
      workspaceError={workspaceError}
      showAccount={false}
      pinnedSessions={pinnedSessions}
      chats={chats}
      loadNextChats={sessionsQuery.next.get(null)}
      retryChats={sessionsQuery.retry.get(null)}
      connection={connection}
      currentPath={location.pathname}
      onCreateThread={() => {
        void navigate("/");
      }}
      onCreateProjectThread={(projectId) => {
        projectsView.setActiveProjectId(projectId);
        void navigate("/");
      }}
      onRemoveProject={async (projectId) => {
        await deleteProject.mutateAsync(projectId);
      }}
      onDeleteSession={async (sessionId) => {
        await deleteSession.mutateAsync(sessionId);
        deleteSessionAlias(sessionId);
        resetStream(sessionId);
        setSessionStatus(sessionId, undefined);
        if (location.pathname === `/sessions/${sessionId}`) void navigate("/");
      }}
      onTogglePinSession={async (sessionId, pinned) => {
        setPendingPinSessionIds((current) => new Set(current).add(sessionId));
        try {
          await toggleSessionPin.mutateAsync({ sessionId, pinned });
        } finally {
          setPendingPinSessionIds((current) => {
            const next = new Set(current);
            next.delete(sessionId);
            return next;
          });
        }
      }}
      pendingPinSessionIds={pendingPinSessionIds}
      onRenameProject={async (projectId, name) => {
        await updateProjectName.mutateAsync({ projectId, name });
      }}
      onSelectThread={(sessionId) => void navigate(sessionPath(sessionId, sessions.find(session => session.id === sessionId)?.nodeId))}
      onLogout={handleLogout}
      projectActionPending={deleteProject.isPending || updateProjectName.isPending}
      sessionActionPending={deleteSession.isPending}
      projectGroups={projectGroups}
    />
  );
}
