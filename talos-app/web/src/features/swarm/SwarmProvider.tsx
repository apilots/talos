import { useQuery } from "@tanstack/react-query";
import { createContext, useContext, useMemo, type ReactNode } from "react";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { gatewaySwarmSource } from "./gateway";
import { useScopedSwarmList } from "./hooks/useSwarmQueries";
import { SwarmSource } from "./source";

const CheckingSwarm = createContext(false);
export const useCheckingSwarm = () => useContext(CheckingSwarm);

export function SwarmProvider({ children, nodeId, sessionId }: {
  children: ReactNode;
  nodeId?: string;
  sessionId: string;
}) {
  const scope = useAppStore(state => connectionScope(state.connection));
  const capability = useQuery({
    queryKey: ["talos", scope, "swarm-capability", nodeId, sessionId],
    enabled: Boolean(nodeId),
    retry: false,
    staleTime: 60_000,
    queryFn: async () => {
      const client = await getTalosClient({ nodeId, sessionId });
      // A relay cannot advertise the selected Computer's Session eligibility.
      const capabilities = await client.capabilities?.read?.();
      return capabilities?.relay === true || capabilities?.swarm === true;
    },
  });
  const source = useMemo(() => gatewaySwarmSource(nodeId ?? "", sessionId), [nodeId, sessionId]);
  const supported = Boolean(nodeId && capability.data && !capability.error);
  const checking = Boolean(nodeId && capability.isPending);
  const list = useScopedSwarmList(source, sessionId, supported);
  const available = supported && !list.error && list.data?.enabled;
  return (
    <CheckingSwarm value={checking || (supported && list.isPending)}>
      <SwarmSource value={available ? source : null}>{children}</SwarmSource>
    </CheckingSwarm>
  );
}
