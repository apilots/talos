import type {
  FileInfo,
  FileScope,
  FileUploadProgress,
} from "@talos/sdk-browser";

import { getTalosClient } from "@/shared/api/client";

export interface UploadFileRequest {
  file: File;
  sessionId?: string;
  nodeId?: string;
  scope: FileScope;
  signal?: AbortSignal;
  onProgress?: (progress: FileUploadProgress) => void;
}

// An open file stays on its original Computer even when the current Session route changes.
export function fileTarget({ nodeId, sessionId }: { nodeId?: string; sessionId?: string }) {
  return nodeId ? { nodeId } : { sessionId };
}

export function fileListQueryKey(connectionKey: string) {
  return ["talos", connectionKey, "files"] as const;
}

export function sessionFileListKey(connectionKey: string, sessionId: string) {
  return [...fileListQueryKey(connectionKey), "library", sessionId] as const;
}

export function fileMetadataPrefixKey(connectionKey: string, fileId: string | null) {
  return ["talos", connectionKey, "file", fileId] as const;
}

export function fileMetadataKey(connectionKey: string, fileId: string | null, owner: { sessionId?: string; nodeId?: string }) {
  return [...fileMetadataPrefixKey(connectionKey, fileId), owner] as const;
}

export function isMarkdownFile(file: Pick<FileInfo, "originalFilename" | "mimeType">) {
  const extension = file.originalFilename.split(".").at(-1)?.toLowerCase();
  return extension === "md" || extension === "markdown"
    || ["text/markdown", "text/x-markdown"].includes(file.mimeType.split(";")[0].trim().toLowerCase());
}

export async function uploadFile({
  file,
  sessionId,
  nodeId,
  scope,
  signal,
  onProgress,
}: UploadFileRequest): Promise<FileInfo> {
  const client = await getTalosClient({ service: "files", sessionId, nodeId });
  signal?.throwIfAborted();
  const response = await client.files.upload(
    {
      filename: file.name,
      scope,
      tags: [],
      metadata: {},
    },
    file,
    { signal, onProgress },
  );
  return response.file;
}
