import type { QueryClient } from "@tanstack/react-query";
import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import type { TalosWebClient } from "./client";
import { productComputer, type SessionDetail } from "./computer-queries";
import { productComputerRecord } from "./computer-target";

export type ProductTarget = {
  nodeId?: string | null;
  sessionId?: string | null;
  readOnly?: boolean;
  service?: "files" | "models";
};

export const MANAGEMENT_LOOKUP_TIMEOUT_MS = 5_000;

export function withManagementTimeout<T>(
  run: (signal: AbortSignal) => Promise<T>,
  timeoutMs = MANAGEMENT_LOOKUP_TIMEOUT_MS,
): Promise<T> {
  const controller = new AbortController();
  let timedOut = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeoutError = () =>
    new TalosApiError({
      code: AppProtocol.ErrorCode.Timeout,
      message: "The management Server did not respond in time.",
      localization: null,
    });
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      const error = timeoutError();
      controller.abort(error);
      reject(error);
    }, timeoutMs);
  });
  const guarded = Promise.resolve()
    .then(() => run(controller.signal))
    .catch((error: unknown) => {
      if (timedOut) throw timeoutError();
      throw error;
    });
  return Promise.race([guarded, timeout]).finally(() => {
    if (timer !== undefined) clearTimeout(timer);
  });
}

/** Product ownership follows the selected Computer, independently of replication. */
export function desktopProductOwner(
  local: TalosWebClient,
  cloud: TalosWebClient,
  queries: QueryClient,
  scope: string,
  signedIn: boolean,
  localComputer: () => Promise<string | null> = () => Promise.resolve("local"),
  selectedComputer?: string,
) {
  const forNode = async (computer?: string): Promise<TalosWebClient> => {
    if (!computer || computer === "local") return local;
    if (computer === await localComputer()) return local;
    if (!signedIn) throw new TalosApiError({ code: AppProtocol.ErrorCode.Unauthenticated, message: "Sign in to access another Computer.", localization: null });
    return cloud.forComputer?.(computer) ?? cloud;
  };
  const resolve = async (target: ProductTarget) => {
    const computer = productComputer(queries, scope, target, selectedComputer);
    return { computer, client: await forNode(computer) };
  };
  const readSession = async (sessionId: string, passive = false): Promise<SessionDetail> => {
    const { client, computer } = await resolve({ sessionId });
    const response = await client.sessions.get({ sessionId, ...(passive && { passive }) });
    return { ...response,
      session: productComputerRecord(response.session, computer),
      owner: client === local ? "desktop" : "server" };
  };
  return { readSession, resolve };
}
