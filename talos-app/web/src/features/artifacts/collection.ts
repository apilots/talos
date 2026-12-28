import { useCallback, useSyncExternalStore } from "react";
import { useInfiniteQuery, useQueryClient, type QueryKey } from "@tanstack/react-query";
import type { AppProtocol, FileInfo } from "@talos/sdk-browser";
import type { ArtifactInfo } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { useConnectionKey, useProjectsQuery } from "@/features/chat/hooks/useChatQueries";
import { chatKeys } from "@/features/chat/hooks/chat-query-keys";
import { useServerCapabilities } from "@/features/computers/hooks";
import { fileListQueryKey, fileTarget, sessionFileListKey } from "@/features/files/api";
import { getTalosClient } from "@/shared/api/client";
import type { SessionDetail } from "@/shared/api/computer-queries";

export type LibraryView = "all" | "attachments" | "artifacts";
export type Owner = { nodeId?: string; sessionId?: string };
export type Item = { file: FileInfo; entry?: ArtifactInfo };
export type CollectionTarget = Owner & { fileId?: string; projectId?: string; withoutProject?: boolean };
type Page = { rows: Array<Item | { file: null; entry: ArtifactInfo }>; nextCursor?: string | null };

export function libraryPath({ nodeId, sessionId, projectId }: CollectionTarget, view: LibraryView = "all") {
  const params = new URLSearchParams();
  if (nodeId) params.set("computerId", nodeId);
  if (sessionId) params.set("sessionId", sessionId);
  if (projectId) params.set("projectId", projectId);
  if (view !== "all" && !projectId) params.set("view", view);
  return params.size ? `/files?${params}` : "/files";
}

export function useCollection(target: CollectionTarget, view: LibraryView, active = true) {
  const scope = useConnectionKey();
  const { sessionId, nodeId, fileId, projectId, withoutProject } = target;
  const published = view === "artifacts";
  const capabilities = useServerCapabilities(active && published, fileTarget(target));
  // Connections advertises the relay itself. The selected Computer owns the list.
  const supported = capabilities.isSuccess ? (capabilities.data.relay || capabilities.data.sessionArtifacts === true) : undefined;
  const query = useInfiniteQuery({
    queryKey: [...(sessionId ? sessionFileListKey(scope, sessionId) : fileListQueryKey(scope)), { nodeId, view, fileId, projectId, withoutProject }],
    enabled: active && (!published || supported === true),
    initialPageParam: undefined as string | undefined,
    queryFn: async ({ pageParam }): Promise<Page> => {
      const client = await getTalosClient({ service: "files", ...fileTarget({ nodeId, sessionId }) });
      const request = { sessionId, limit: 50, ...(pageParam ? { cursor: pageParam } : {}) };
      if (view === "artifacts") {
        const page = await client.artifacts.list({ ...request, fileId, projectId, withoutProject });
        return { rows: page.data.map(entry => entry.file && entry.status === "saved"
          ? { file: entry.file, entry } : { file: null, entry }), nextCursor: page.nextCursor };
      }
      const page = await client.files.list(view === "attachments" ? { ...request, attachmentsOnly: true } : request);
      return { rows: page.data.map(file => ({ file })), nextCursor: page.nextCursor };
    },
    getNextPageParam: page => page.nextCursor ?? undefined,
    refetchInterval: q => q.state.error || (fileId && !q.state.data?.pages[0]?.rows.length) ? false : 30_000,
    refetchOnWindowFocus: true,
    retry: false,
  });
  const capabilityError = published && capabilities.error;
  const rows = query.isSuccess && (!published || supported) ? query.data.pages.flatMap(page => page.rows) : [];
  const refresh = () => published && supported !== true ? capabilities.refetch() : query.refetch();
  return { query, rows, supported, error: capabilityError || query.error, refresh, count: rows.filter(row => row.file).length };
}

// Read existing sidebar titles once per collection, without waking one Computer per card.
export function useOriginLabels(nodeId?: string, enabled = true) {
  const scope = useConnectionKey();
  const cache = useQueryClient();
  const { t } = useTranslation("files");
  const projects = useProjectsQuery(nodeId, enabled);
  const queries = cache.getQueryCache();
  const relevant = useCallback(({ queryKey: key }: { queryKey: QueryKey }) =>
    key[0] === "talos" && key[1] === scope &&
    ((key[2] === "sessions" && key[3] === nodeId) || (key[2] === "session" && key[4] === nodeId)), [scope, nodeId]);
  // Observe only existing sidebar and detail queries. No per-card Session requests.
  useSyncExternalStore(useCallback((notify: () => void) => queries.subscribe(event => {
    if ((event.type === "updated" || event.type === "removed") && relevant(event.query)) notify();
  }), [queries, relevant]), () => queries.findAll({ predicate: relevant }).reduce((sum, q) => sum + q.state.dataUpdateCount, 0));
  const titles = new Map<string, string>();
  const windows = cache.getQueriesData<AppProtocol.SessionListResponse>({ queryKey: [...chatKeys.sessions(scope), nodeId] });
  for (const [, page] of windows) {
    for (const session of page?.sessions ?? []) if (session.title) titles.set(session.id, session.title);
  }
  function sessionName(id: string) {
    const detail = cache.getQueryData<SessionDetail>(chatKeys.session(scope, id, nodeId));
    return detail?.session.title || titles.get(id) || `${t("session")} · ${id.slice(0, 8)}`;
  }
  function projectName(entry: ArtifactInfo) {
    if (entry.projectState === "none") return t("noProject");
    if (entry.projectState === "unavailable") return t("unavailable");
    return projects.data?.find(p => p.id === entry.origin.projectId)?.name ?? t("project");
  }
  return { projects, sessionName, projectName };
}
