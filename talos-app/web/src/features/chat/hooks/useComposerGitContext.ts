import { useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-core";
import { sessionCheckoutKey } from "@/shared/api/product-queries";
import { getTalosClient } from "@/shared/api/client";

export function useComposerGitContext({
  scope, nodeId, projectId, sessionId, enabled,
}: {
  scope: string;
  nodeId?: string;
  projectId?: string;
  sessionId?: string;
  enabled: boolean;
}) {
  const source: AppProtocol.GitCheckoutSource | undefined = sessionId
    ? { kind: "session", sessionId }
    : projectId ? { kind: "project", projectId } : undefined;
  return useQuery({
    queryKey: sessionId
      ? sessionCheckoutKey(scope, sessionId)
      : ["talos", scope, "git-checkout", "project", nodeId, source],
    queryFn: async () => {
      if (!source) throw new Error("A Git checkout requires a project or Session.");
      const client = await getTalosClient(sessionId ? { sessionId, readOnly: true } : { nodeId, readOnly: true });
      return client.fs.gitCheckout({ source });
    },
    enabled: Boolean(source && enabled),
    retry: false,
  });
}
