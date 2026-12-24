import { getTalosClient } from "./client";
import { sessionCheckoutKey } from "./computer-queries";

/** The session workspace reads the owning Computer's checkout. */
export function sessionCheckoutQuery(scope: string, sessionId: string) {
  return {
    queryKey: sessionCheckoutKey(scope, sessionId),
    queryFn: async () => (await getTalosClient({ sessionId, readOnly: true }))
      .fs.gitCheckout({ source: { kind: "session" as const, sessionId } }),
    retry: false,
  };
}
