import { sessionCheckoutKey } from "@/shared/api/computer-queries";
import { useMemo } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { chatKeys, useConnectionKey } from "./useChatQueries";
import { invalidateSessionsQueries } from "./chat-query-keys";

export function useSessionQueryInvalidation(sessionId: string) {
  const connectionKey = useConnectionKey();
  const queryClient = useQueryClient();

  const invalidateSessionQueries = useMemo(() => {
    let requested = false;
    let inFlight: Promise<void> | undefined;
    async function refresh() {
      try {
        while (requested) {
          requested = false;
          await queryClient.invalidateQueries({ queryKey: ["talos", connectionKey, "automation"] });
          await invalidateSessionsQueries(queryClient);
          await Promise.all([
            chatKeys.session(connectionKey, sessionId),
            sessionCheckoutKey(connectionKey, sessionId),
            chatKeys.activeTurn(connectionKey, sessionId),
            chatKeys.subagents(connectionKey, sessionId),
          ].map((queryKey) => queryClient.invalidateQueries({ queryKey })));
        }
      } finally {
        inFlight = undefined;
      }
    }
    return () => {
      // Serialize notification bursts and retain changes arriving during a read.
      requested = true;
      inFlight ??= Promise.resolve().then(refresh);
      return inFlight;
    };
  }, [connectionKey, queryClient, sessionId]);

  return { connectionKey, invalidateSessionQueries, queryClient };
}
