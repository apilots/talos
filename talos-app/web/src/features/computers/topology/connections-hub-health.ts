import { useQuery } from "@tanstack/react-query";
import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import { readGatewayHealth } from "@/features/auth/api";
import { getDesktopBridge } from "@/shared/api/desktop-client";

export function useConnectionsHubHealth(endpoint?: string) {
  const query = useQuery({
    queryKey: ["connections-hub-health", endpoint],
    enabled: Boolean(endpoint),
    queryFn: async ({ signal }) => {
      const origin = getDesktopBridge() ? DESKTOP_CLOUD_ORIGIN : endpoint!;
      const health = await readGatewayHealth(origin, AbortSignal.any([signal, AbortSignal.timeout(5_000)]));
      if (health?.status !== "healthy" && health?.status !== "ok") {
        throw new Error("Talos Connections did not report a healthy status.");
      }
      return health;
    },
    networkMode: "always",
    retry: false,
    refetchInterval: 20_000,
    staleTime: 5_000,
  });
  const status = !endpoint ? "notConfigured" : query.isError ? "offline" : query.data ? "online" : "checking";
  return { status, reported: query.data, lastSuccessfulCheck: query.dataUpdatedAt };
}

export type ConnectionsHubHealth = ReturnType<typeof useConnectionsHubHealth>;
