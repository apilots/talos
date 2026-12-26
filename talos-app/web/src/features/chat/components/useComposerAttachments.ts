import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { AppProtocol } from "@talos/sdk-browser";
import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type {
  FileInfo,
  FileScope,
  FileUploadProgress,
} from "@talos/sdk-browser";

import { fileListQueryKey, uploadFile } from "@/features/files/api";
import { AttachmentSessionContext } from "@/shared/api/attachment-session";
import { getTalosClient } from "@/shared/api/client";
import { useConnectionKey } from "../hooks/useChatQueries";

export type ComposerAttachmentKind = "image" | "file";

export type ComposerAttachmentItem =
  | { id: string; fileId: string; status: "restoring" }
  | { id: string; fileId: string; status: "restoreFailed"; error: AppProtocol.ApiError }
  | {
      id: string;
      status: "uploading";
      file: File;
      progress: FileUploadProgress | null;
    }
  | {
      id: string;
      status: "ready";
      file: FileInfo;
    }
  | {
      id: string;
      status: "failed";
      file: File;
      error: AppProtocol.ApiError;
    };

interface UseComposerAttachmentsOptions {
  nodeId?: string;
  scope: FileScope;
  supportedKinds: ComposerAttachmentKind[];
  initialFileIds?: string[];
  onChange?: () => void;
}

function attachmentKind(file: Pick<FileInfo, "mimeType">): ComposerAttachmentKind {
  return file.mimeType.startsWith("image/") ? "image" : "file";
}

function browserFileKind(file: File): ComposerAttachmentKind {
  return file.type.startsWith("image/") ? "image" : "file";
}

function fileMatchesScope(file: FileInfo, scope: FileScope) {
  if (file.scope.type === "personal") {
    return true;
  }
  return scope.type === "project" && file.scope.projectId === scope.projectId;
}

function readyItem(file: FileInfo, id = file.fileId): ComposerAttachmentItem {
  return { id, status: "ready", file };
}

export function useComposerAttachments({
  nodeId,
  scope,
  supportedKinds,
  initialFileIds, onChange,
}: UseComposerAttachmentsOptions) {
  const queryClient = useQueryClient();
  const connectionKey = useConnectionKey();
  const sessionId = useContext(AttachmentSessionContext);
  const draftNodeId = sessionId ? undefined : nodeId;
  const [items, setItems] = useState<ComposerAttachmentItem[]>(() =>
    (initialFileIds ?? []).map(fileId => ({ id: fileId, fileId, status: "restoring" })));
  const [availableFiles, setAvailableFiles] = useState<FileInfo[]>([]);
  const [availableNextCursor, setAvailableNextCursor] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [isLoadingMore, setIsLoadingMore] = useState(false);
  const [error, setError] = useState<AppProtocol.ApiError | null>(null);
  const controllers = useRef(new Map<string, AbortController>());
  const nextUploadId = useRef(1);
  const restoreFile = useCallback(async (fileId: string) => {
    controllers.current.get(fileId)?.abort();
    const controller = new AbortController();
    controllers.current.set(fileId, controller);
    let restored: ComposerAttachmentItem;
    try {
      const client = await getTalosClient({ service: "files", sessionId, nodeId: draftNodeId });
      restored = readyItem((await client.files.read({ fileId })).file, fileId);
    } catch (failure) {
      restored = { id: fileId, fileId, status: "restoreFailed", error: userVisibleError(failure, "Files could not be loaded.") };
    } finally {
      if (controllers.current.get(fileId) === controller) controllers.current.delete(fileId);
    }
    if (!controller.signal.aborted) setItems(current => current.map(item =>
      item.id === fileId && item.status === "restoring" ? restored : item));
  }, [draftNodeId, sessionId]);
  useEffect(() => {
    initialFileIds?.forEach(fileId => { void restoreFile(fileId); });
  }, [initialFileIds, restoreFile]);
  useEffect(
    () => () => {
      for (const controller of controllers.current.values()) {
        controller.abort();
      }
      controllers.current.clear();
    },
    [],
  );

  const supported = useMemo(() => new Set(supportedKinds), [supportedKinds]);
  const attachments = useMemo(
    () =>
      items.flatMap<Pick<FileInfo, "fileId">>((item) =>
        item.status === "ready" ? [item.file]
          : item.status === "restoring" || item.status === "restoreFailed" ? [{ fileId: item.fileId }] : [],
      ),
    [items],
  );


  function retryRestore(fileId: string) {
    setItems(current => current.map(item => item.id === fileId && item.status === "restoreFailed"
      ? { id: fileId, fileId, status: "restoring" } : item));
    void restoreFile(fileId);
  }

  function select(file: FileInfo) {
    if (items.some(item => item.status === "ready" && item.file.fileId === file.fileId)) return;
    if (!fileMatchesScope(file, scope) || !supported.has(attachmentKind(file))) {
      setError({ code: AppProtocol.ErrorCode.UnsupportedAttachment, localization: null,
        message: "The selected file is not supported by the active project and model." });
      return;
    }
    setError(null);
    const retained = items.some(item => (item.status === "restoring" || item.status === "restoreFailed") && item.fileId === file.fileId);
    if (!retained) onChange?.();
    controllers.current.get(file.fileId)?.abort();
    setItems((current) =>
      current.some(item => (item.status === "restoring" || item.status === "restoreFailed") && item.fileId === file.fileId)
        ? current.map(item => item.id === file.fileId ? readyItem(file) : item)
        : current.some((item) => item.status === "ready" && item.file.fileId === file.fileId)
        ? current
        : [...current, readyItem(file)],
    );
  }

  async function upload(files: readonly File[]) {
    if (files.length === 0) {
      return;
    }

    onChange?.();
    setError(null);
    const newItems = files.map((file): ComposerAttachmentItem => {
      const id = `upload-${nextUploadId.current}`;
      nextUploadId.current += 1;
      if (!supported.has(browserFileKind(file))) {
        return {
          id,
          status: "failed",
          file,
          error: { code: AppProtocol.ErrorCode.UnsupportedAttachment, localization: null,
            message: "The active model does not support this attachment type." },
        };
      }
      controllers.current.set(id, new AbortController());
      return {
        id,
        status: "uploading" as const,
        file,
        progress: null,
      };
    });
    const pendingItems = newItems.filter(
      (item): item is Extract<ComposerAttachmentItem, { status: "uploading" }> =>
        item.status === "uploading",
    );
    setItems((current) => [...current, ...newItems]);

    let uploadedAny = false;
    await Promise.all(
      pendingItems.map(async (item) => {
        const controller = controllers.current.get(item.id);
        if (!controller) {
          return;
        }
        try {
          const uploaded = await uploadFile({
            file: item.file,
            scope,
            sessionId,
            nodeId: draftNodeId,
            signal: controller.signal,
            onProgress: (progress) => {
              setItems((current) =>
                current.map((currentItem) =>
                  currentItem.id === item.id && currentItem.status === "uploading"
                    ? { ...currentItem, progress }
                    : currentItem,
                ),
              );
            },
          });
          if (controller.signal.aborted) {
            return;
          }
          uploadedAny = true;
          setItems((current) =>
            current.map((currentItem) =>
              currentItem.id === item.id ? readyItem(uploaded, item.id) : currentItem,
            ),
          );
        } catch (uploadError) {
          if (controller.signal.aborted) {
            return;
          }
          const error = userVisibleError(uploadError, "File upload failed.");
          setItems((current) =>
            current.map((currentItem) =>
              currentItem.id === item.id
                ? {
                    id: item.id,
                    status: "failed",
                    file: item.file,
                    error,
                  }
                : currentItem,
            ),
          );
        } finally {
          controllers.current.delete(item.id);
        }
      }),
    );
    if (uploadedAny) {
      await queryClient.invalidateQueries({
        queryKey: fileListQueryKey(connectionKey),
      });
    }
  }

  async function loadAvailable() {
    setIsLoading(true);
    setError(null);
    try {
      const response = await (await getTalosClient({ service: "files", sessionId, nodeId: draftNodeId })).files.list({ limit: 100 });
      setAvailableFiles(
        response.data.filter(
          (file) => fileMatchesScope(file, scope) && supported.has(attachmentKind(file)),
        ),
      );
      setAvailableNextCursor(response.nextCursor);
    } catch (listError) {
      setError(userVisibleError(listError, "Files could not be loaded."));
      throw listError;
    } finally {
      setIsLoading(false);
    }
  }

  async function loadMoreAvailable() {
    if (availableNextCursor === null) {
      return;
    }
    setIsLoadingMore(true);
    setError(null);
    try {
      const response = await (await getTalosClient({ service: "files", sessionId, nodeId: draftNodeId })).files.list({
        cursor: availableNextCursor, limit: 100,
      });
      const nextFiles = response.data.filter(
        (file) => fileMatchesScope(file, scope) && supported.has(attachmentKind(file)),
      );
      setAvailableFiles((current) => [
        ...new Map(
          [...current, ...nextFiles].map((file) => [file.fileId, file]),
        ).values(),
      ]);
      setAvailableNextCursor(response.nextCursor);
    } catch (listError) {
      setError(userVisibleError(listError, "Files could not be loaded."));
      throw listError;
    } finally {
      setIsLoadingMore(false);
    }
  }

  function remove(id: string) {
    onChange?.();
    controllers.current.get(id)?.abort();
    controllers.current.delete(id);
    setItems((current) => current.filter((item) => item.id !== id));
  }

  function clearSubmitted() {
    // A later paste may already be uploading when the previous Turn is accepted.
    const submitted = new Set(items.map(item => item.id));
    for (const id of submitted) {
      controllers.current.get(id)?.abort();
      controllers.current.delete(id);
    }
    setItems(current => current.filter(item => !submitted.has(item.id)));
    setError(null);
  }

  const hasPendingUploads = items.some((item) => item.status === "uploading");
  const hasFailedUploads = items.some((item) => item.status === "failed");

  return {
    items,
    attachments,
    fileIds: attachments.map((file) => file.fileId),
    availableFiles,
    upload,
    loadAvailable,
    loadMoreAvailable,
    select,
    retryRestore,
    remove,
    clearSubmitted,
    error,
    clearError: () => setError(null),
    isLoading,
    isLoadingMore,
    hasMoreAvailable: availableNextCursor !== null,
    hasPendingUploads,
    hasFailedUploads,
    hasInvalidAttachments: items.some(
      item => item.status === "ready" && (!fileMatchesScope(item.file, scope) || !supported.has(attachmentKind(item.file))),
    ),
  };
}
