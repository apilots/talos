import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useConnectionKey } from "@/features/chat/hooks/chat-query-keys";
import { fileListQueryKey, fileMetadataKey, fileMetadataPrefixKey, fileTarget, uploadFile } from "@/features/files/api";
import { downloadFile } from "@/features/files/hooks/useFileContent";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import type { Owner } from "./collection";

export function useFileActions({ nodeId, sessionId }: Owner) {
  const scope = useConnectionKey();
  const cache = useQueryClient();
  const client = () => getTalosClient({ service: "files", ...fileTarget({ nodeId, sessionId }) });
  const refresh = () => cache.invalidateQueries({ queryKey: fileListQueryKey(scope) });
  // A file may have been opened before the local Computer identity resolved.
  const metadata = (id: string) => ({
    queryKey: fileMetadataPrefixKey(scope, id),
    predicate: ({ queryKey }: { queryKey: readonly unknown[] }) => {
      const owner = queryKey.at(-1) as Owner;
      return !nodeId || !owner.nodeId || owner.nodeId === nodeId;
    },
  });
  const upload = useMutation({
    mutationFn: (file: File) => uploadFile({ file, nodeId, scope: { type: "personal" } }),
    onSuccess: file => {
      cache.setQueryData(fileMetadataKey(scope, file.fileId, { nodeId }), { file });
      return refresh();
    },
  });
  const update = useMutation({
    mutationFn: async (request: { fileId: string; tags: string[]; metadata: Record<string, string> }) =>
      (await client()).files.update(request),
    onSuccess: async ({ file }) => {
      cache.setQueryData(fileMetadataKey(scope, file.fileId, { sessionId, nodeId }), { file });
      await Promise.all([refresh(), cache.invalidateQueries(metadata(file.fileId))]);
    },
  });
  const remove = useMutation({
    mutationFn: async (fileId: string) => (await client()).files.delete({ fileId }),
    onSuccess: async (_, fileId) => {
      const store = useAppStore.getState();
      if (store.workspaceOwner?.scope === scope) store.closeWorkspaceFileWindows(fileId, nodeId);
      const filter = metadata(fileId);
      await cache.cancelQueries(filter);
      cache.removeQueries(filter);
      await refresh();
    },
  });
  const download = useMutation({
    mutationFn: async (fileId: string) => {
      const { file, data } = await (await client()).files.content({ fileId });
      downloadFile(data, file.originalFilename, file.mimeType);
    },
  });
  return { upload, update, remove, download };
}
