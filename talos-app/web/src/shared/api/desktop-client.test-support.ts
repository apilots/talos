import type { AppProtocol } from "@talos/sdk-core";
import type { DesktopRendererBridge } from "@talos/sdk-app-server/desktop";

export function bridgeWithInvoke(invoke: <T>(method: AppProtocol.ClientMethod, params?: unknown) => Promise<T>): DesktopRendererBridge {
  return {
    invoke: async <T>(method: AppProtocol.ClientMethod, params: unknown) => ({ status: "success", data: await invoke<T>(method, params) }),
    onEvent: () => () => undefined,
    onSubscriptionTerminated: () => () => undefined,
  };
}

export function bridgeWithResponses(
  responses: Partial<Record<AppProtocol.ClientMethod, unknown>>,
): DesktopRendererBridge {
  return bridgeWithInvoke(function <T>(method: AppProtocol.ClientMethod, params?: unknown) {
    if (Object.prototype.hasOwnProperty.call(responses, method)) {
      return Promise.resolve(responses[method] as T);
    }
    return Promise.reject(new Error(`unexpected method: ${method} ${JSON.stringify(params)}`));
  });
}
