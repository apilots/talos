import { useEffect, useRef, useState } from "react";
import { skipToken, useQuery } from "@tanstack/react-query";
import type { FilePreviewDescriptor, FilePreviewSource } from "@talos/sdk-core";
import { getTalosClient, type TalosWebClient } from "@/shared/api/client";
import { fileResourceNode } from "@/shared/lib/open-resource";

export type PreviewGrant = { nodeId?: string; descriptor: FilePreviewDescriptor; api: TalosWebClient["files"]["preview"]; key: string };

export function isRelativePreviewPath(path: string) {
  return !/^(?:[\\/]|[a-z]:[\\/]|file:)/i.test(path);
}

/** The mounted workspace tab owns the grant. Switching sessions keeps it alive;
 * closing the tab or changing account releases it through the captured client. */
export function useFilePreview(source: FilePreviewSource, scope: string, instanceKey: string, owner: { sessionId?: string; nodeId?: string }, checkoutKey?: string, resolvingCheckout = false) {
  const [revision, setRevision] = useState(0);
  const fileId = source.kind === "file" ? source.fileId : null;
  const sessionId = source.kind === "sessionPath" ? source.sessionId : owner.sessionId;
  const explicitNode = (source.kind === "file" ? source.nodeId : undefined) ?? owner.nodeId;
  const path = source.kind === "sessionPath" ? source.path : null;
  const checkout = path !== null && isRelativePreviewPath(path) ? checkoutKey : undefined;
  const resourceKey = JSON.stringify([scope, instanceKey, fileId, sessionId, path, explicitNode]);
  const target = useRef<{ resourceKey: string; nodeId?: string } | null>(null);
  const key = JSON.stringify([resourceKey, revision, checkout]);
  const [state, setState] = useState<{ key: string; grant?: PreviewGrant; error?: unknown }>();
  useEffect(() => {
    if (target.current?.resourceKey !== resourceKey) {
      target.current = { resourceKey, nodeId: explicitNode ?? fileResourceNode(scope, sessionId) };
    }
    const { nodeId } = target.current;
    if (resolvingCheckout) return;
    let disposed = false;
    let release: (() => void) | undefined;
    const prepare = async () => {
      const { files } = await getTalosClient({ service: "files", nodeId });
      if (disposed) return;
      const source: FilePreviewSource = fileId !== null ? { kind: "file", fileId, ...(nodeId ? { nodeId } : {}) } : { kind: "sessionPath", sessionId: sessionId!, path: path! };
      const descriptor = await files.preview.prepare({ source });
      release = () => void files.preview.close({ previewId: descriptor.previewId }).catch(error => console.warn("Preview release failed", error));
      if (disposed) release();
      else setState({ key, grant: { key, nodeId, descriptor, api: files.preview } });
    };
    void prepare().catch(error => { if (!disposed) setState({ key, error }); });
    return () => { disposed = true; release?.(); };
  }, [key, resourceKey, scope, fileId, sessionId, path, explicitNode, resolvingCheckout]);
  const current = state?.key === key ? state : undefined;
  return { nodeId: current?.grant?.nodeId ?? explicitNode, grant: current?.grant, error: current?.error, pending: !current, refresh: () => setRevision(value => value + 1) };
}

export function usePreviewContent(grant: PreviewGrant | undefined, enabled: boolean, resourcePath = grant?.descriptor.entryPath) {
  const previewId = grant?.descriptor.previewId;
  return useQuery({
    queryKey: ["talos", "preview-content", grant?.key, previewId, resourcePath],
    queryFn: grant && previewId !== undefined && resourcePath !== undefined
      ? () => grant.api.content({ previewId, entryPath: resourcePath }) : skipToken,
    enabled: !!grant && enabled, retry: false, refetchOnWindowFocus: false,
  });
}
