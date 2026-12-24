import { useSelectedComputerId } from "@/features/computers";
import { useQuery } from "@tanstack/react-query";

import { useConnectionKey } from "@/features/chat";
import { getProfile } from "../api";

export function profileKey(connectionKey: string, nodeId?: string) {
  return ["talos", connectionKey, "profile", nodeId] as const;
}

export function useProfileQuery() {
  const connectionKey = useConnectionKey();
  const nodeId = useSelectedComputerId();

  return useQuery({
    queryKey: profileKey(connectionKey, nodeId),
    queryFn: () => getProfile(nodeId),
  });
}
