import { getTalosClient } from "./client";
import { sessionCheckoutKey } from "./product-queries";

/** Both the composer and the session workspace read the owning Worker's checkout. */
export function sessionCheckoutQuery(scope: string, sessionId: string) {
  return {
    queryKey: sessionCheckoutKey(scope, sessionId),
    queryFn: async () => (await getTalosClient({ sessionId, readOnly: true }))
      .fs.gitCheckout({ source: { kind: "session" as const, sessionId } }),
    retry: false,
  };
}
