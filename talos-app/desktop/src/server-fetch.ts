import { getCACertificates } from "node:tls";
import { Agent, WebSocket as ServerSocket } from "undici";
import {
  AppProtocol,
  HEADER_DEVICE_KEY_ID,
  HEADER_ROUTE_DEVICE_PROOF,
  HEADER_NEGOTIATED_NATIVE_FALLBACK,
  TalosApiError,
} from "@talos/sdk-core";
import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import type { DesktopAppServerController } from "./app-server-controller";

export function trustedServerUrl(value: string): URL {
  const url = new URL(value);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (url.username || url.password || (url.protocol !== "https:" && !(url.protocol === "http:" && loopback))) {
    throw new Error("The Desktop Server URL must use HTTPS or loopback HTTP without credentials.");
  }
  return url;
}

export interface ServerFetchOptions {
  /** Only the trusted main-process route manager may forward negotiated Native fallback headers. */
  allowNegotiatedRouteHeaders?: boolean;
  expectedOrigin?: string;
}

/** The shared SDK supplies the API path, body and credentials. The host supplies the destination and TLS trust. */
export function serverFetch(
  runtime: DesktopAppServerController,
  fetchOptions: ServerFetchOptions = {},
) {
  let configured: Promise<{ origin: URL; dispatcher?: Agent }> | undefined;
  function connection() {
    return configured ??= runtime.invoke<AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null)
      .then(identity => {
        if (!identity.connectionsEndpoint) throw new Error("The Desktop Server is unavailable.");
        const origin = trustedServerUrl(identity.connectionsEndpoint);
        if (fetchOptions.expectedOrigin && origin.origin !== fetchOptions.expectedOrigin) {
          throw new Error("The Desktop Server changed.");
        }
        const ca = identity.connectionsTrustedCaPem;
        // Deployments may trust their self-signed server certificate directly.
        const dispatcher = ca ? new Agent({ connect: { ca: [...getCACertificates("default"), ca], allowPartialTrustChain: true } }) : undefined;
        return { origin, dispatcher };
      }).catch(error => { configured = undefined; throw error; });
  }
  const send: typeof fetch = async (input, init) => {
    const request = new Request(input, init);
    const url = new URL(request.url);
    const publicHealth = request.method === "GET" && url.pathname === "/health" && !url.search;
    // Stripping a retired routing header would turn a remote operation into a local one.
    if (request.headers.has("x-talos-source-peer")) throw new Error("Unsupported Desktop routing header.");
    if (url.protocol + "//" + url.host !== DESKTOP_CLOUD_ORIGIN || (!url.pathname.startsWith("/v1/") && !publicHealth)) {
      throw new Error("Invalid Desktop Server resource.");
    }
    try {
      const { origin, dispatcher } = await connection();
      const target = new URL(origin.origin);
      target.pathname = url.pathname;
      target.search = url.search;
      const headers = new Headers();
      const allowedHeaders = publicHealth
        ? ["accept"]
        : [
            "accept", "authorization", "content-type", "idempotency-key", "last-event-id", "range",
            "x-talos-computer", "x-talos-file-transfer",
            "origin", "access-control-request-headers", "access-control-request-method",
            ...(fetchOptions.allowNegotiatedRouteHeaders
              ? [HEADER_NEGOTIATED_NATIVE_FALLBACK, HEADER_DEVICE_KEY_ID, HEADER_ROUTE_DEVICE_PROOF]
              : []),
          ];
      for (const name of allowedHeaders) {
        const value = request.headers.get(name);
        if (value !== null) headers.set(name, value);
      }
      // Preserve known lengths for signed bytes. Streaming them again would force
      // Connections to reserve the full unknown-length upload budget for every POST.
      const body = init?.body instanceof Uint8Array ? init.body : request.body;
      const options = { method: request.method, headers, body, signal: request.signal,
        cache: publicHealth ? "no-store" as const : undefined,
        redirect: "error" as const, duplex: "half" as const, dispatcher };
      return await fetch(target, options);
    } catch (error) {
      if (request.signal.aborted) throw error;
      console.error("Desktop Server request failed", error);
      const apiError = error instanceof TalosApiError ? error.apiError : {
        code: AppProtocol.ErrorCode.ServiceUnavailable, message: "The Talos Server is unavailable.", localization: null,
      };
      return Response.json({ status: "error", error: apiError }, { status: 503 });
    }
  };
  return Object.assign(send, {
    async desktopSocket() {
      const { origin, dispatcher } = await connection();
      return {
        origin: origin.origin,
        openSocket: (url: string) => new ServerSocket(url, { dispatcher }) as unknown as WebSocket,
      };
    },
  });
}
