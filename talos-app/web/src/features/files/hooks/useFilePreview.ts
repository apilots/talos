import { useEffect, useRef, useState } from "react";
import { skipToken, useQuery } from "@tanstack/react-query";
import type { AppProtocol, FilePreviewDescriptor, FilePreviewSource } from "@talos/sdk-core";
import { sessionCheckoutKey } from "@/shared/api/product-queries";
import { getTalosClient } from "@/shared/api/client";

/** The mounted workspace tab owns the grant. Switching sessions keeps it alive;
 * closing the tab or changing account releases it through the captured client. */
export function useFilePreview(source: FilePreviewSource, scope: string, instanceKey: string, owner: { sessionId?: string; nodeId?: string }) {
  const [revision, setRevision] = useState(0);
  const fileId = source.kind === "file" ? source.fileId : null;
  const sessionId = source.kind === "sessionPath" ? source.sessionId : owner.sessionId;
  const nodeId = source.kind === "file" ? source.nodeId ?? owner.nodeId : undefined;
  const path = source.kind === "sessionPath" ? source.path : null;
  const relative = path !== null && !/^(?:[\\/]|[a-z]:[\\/]|file:)/i.test(path);
  const observedCheckout = useQuery<AppProtocol.GitCheckoutResponse>({
    queryKey: sessionCheckoutKey(scope, relative ? sessionId : undefined),
    queryFn: skipToken,
    enabled: false,
  }).data?.checkout;
  const checkout = observedCheckout ? JSON.stringify([observedCheckout.checkoutRoot, observedCheckout.currentBranch]) : undefined;
  const lastCheckout = useRef(checkout);
  useEffect(() => {
    if (lastCheckout.current !== undefined && checkout !== undefined && lastCheckout.current !== checkout) {
      setRevision((value) => value + 1);
    }
    lastCheckout.current = checkout;
  }, [checkout]);
  const key = JSON.stringify([scope, instanceKey, fileId, sessionId, path, nodeId, revision]);
  const [state, setState] = useState<{ key: string; descriptor?: FilePreviewDescriptor; error?: unknown }>();
  useEffect(() => {
    let disposed = false;
    let release: (() => void) | undefined;
    const prepare = async () => {
      const { files } = await getTalosClient({ service: "files", sessionId, nodeId });
      if (disposed) return;
      const source: FilePreviewSource = fileId !== null ? { kind: "file", fileId, ...(nodeId ? { nodeId } : {}) } : { kind: "sessionPath", sessionId: sessionId!, path: path! };
      const descriptor = await files.preview.prepare({ source });
      release = () => void files.preview.close({ previewId: descriptor.previewId }).catch(error => console.warn("Preview release failed", error));
      if (disposed) release();
      else setState({ key, descriptor });
    };
    void prepare().catch(error => { if (!disposed) setState({ key, error }); });
    return () => { disposed = true; release?.(); };
  }, [key, fileId, sessionId, path, nodeId]);
  const current = state?.key === key ? state : undefined;
  return { descriptor: current?.descriptor, error: current?.error, pending: !current, refresh: () => setRevision(value => value + 1) };
}

export function usePreviewContent(descriptor: FilePreviewDescriptor | undefined, enabled: boolean, resourcePath = descriptor?.entryPath) {
  const previewId = descriptor?.previewId;
  return useQuery({
    queryKey: ["talos", "preview-content", previewId, resourcePath],
    queryFn: previewId !== undefined && resourcePath !== undefined
      ? () => getTalosClient().files.preview.content({ previewId, entryPath: resourcePath }) : skipToken,
    enabled: !!descriptor && enabled, retry: false, refetchOnWindowFocus: false,
  });
}
