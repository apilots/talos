import { useQuery } from "@tanstack/react-query";
import type { AppProtocol, WorkspaceDocKind } from "@talos/sdk-core";
import { useEnvironmentKey } from "@/features/computers";
import { getTalosClient } from "@/shared/api/client";

export function useWorkspaceDoc(kind: WorkspaceDocKind, target: AppProtocol.WorkspaceDocListRequest = {}, enabled = true) {
  const scope = useEnvironmentKey();
  return useQuery({
    queryKey: ["talos", scope, "workspace-doc", target, kind],
    queryFn: async () => (await getTalosClient().workspaceDocs.get(kind, target)).doc,
    refetchOnWindowFocus: false,
    enabled,
  });
}
