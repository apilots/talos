import { useQuery } from "@tanstack/react-query";
import type { AppProtocol } from "@talos/sdk-browser";
import { createContext, useContext, type ReactNode } from "react";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { getTalosClient } from "@/shared/api/client";
import { useAppStore } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { isLiveSwarmStatus } from "./swarmPresentation";

export interface SwarmSession {
  scope: string;
  nodeId: string;
  sessionId: string;
  tasks: AppProtocol.SwarmTaskSnapshot[];
}

const Session = createContext<SwarmSession | undefined>(undefined);
const CheckingSwarm = createContext(false);
export const useCheckingSwarm = () => useContext(CheckingSwarm);

export function useSwarmSession(sessionId: string) {
  const session = useContext(Session);
  return session?.sessionId === sessionId ? session : undefined;
}

export function SwarmProvider({ children, nodeId, sessionId }: {
  children: ReactNode;
  nodeId?: string;
  sessionId: string;
}) {
  const scope = useAppStore(state => connectionScope(state.connection));
  const capability = useQuery({
    queryKey: ["talos", scope, "swarm-capability", nodeId, sessionId],
    enabled: Boolean(nodeId && sessionId),
    retry: false,
    staleTime: 60_000,
    queryFn: async () => {
      const client = await getTalosClient({ nodeId, sessionId });
      // A relay cannot advertise the selected Computer's Session eligibility.
      const capabilities = await client.capabilities?.read?.();
      return capabilities?.relay === true || capabilities?.swarm === true;
    },
  });
  const supported = Boolean(nodeId && sessionId && capability.data && !capability.error);
  const list = useQuery({
    queryKey: ["talos", scope, "swarm", nodeId, sessionId, "list"],
    enabled: supported,
    retry: (count, error) => count === 0 && isServiceUnavailable(error),
    gcTime: 0,
    queryFn: async () => (await getTalosClient({ nodeId, sessionId })).swarm.list({ sessionId }),
    refetchInterval: ({ state }) =>
      (!state.error || isServiceUnavailable(state.error)) && state.data?.enabled
        && state.data.tasks.some(task => isLiveSwarmStatus(task.status))
        ? 3_000 : false,
  });
  const checking = Boolean(nodeId && sessionId && (capability.isPending || (supported && list.isPending)));
  const session = nodeId && supported && !list.error && list.data?.enabled
    ? { scope, nodeId, sessionId, tasks: list.data.tasks } : undefined;
  return (
    <CheckingSwarm value={checking}>
      <Session value={session}>{children}</Session>
    </CheckingSwarm>
  );
}
