import { isRouteDrainingConflictResponse } from "@talos/sdk-core";
import type { RouteMedia } from "./route-media";
import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";
import {
  combineAbortSignals,
  createBrowserTalosClient,
  HEADER_DEVICE_KEY_ID,
  HEADER_NEGOTIATED_NATIVE_FALLBACK,
  HEADER_ROUTE_DEVICE_PROOF,
  HEADER_ROUTE_SESSION_TOKEN,
  QUEUE_LIST_PATH,
  restrictedSessionRead,
  signedRequest,
  RouteSelectionError,
  validateHttpsOrigin,
  type BrowserComputerRoutesOptions,
} from "@talos/sdk-browser";
import type { DesktopAppServerController } from "./app-server-controller";
import { serverFetch } from "./server-fetch";

const ALLOWED_ALTERNATE_HEADERS = new Set([
  "accept",
  "range",
  "x-talos-route-operation",
  "content-type",
  HEADER_ROUTE_SESSION_TOKEN,
  HEADER_ROUTE_DEVICE_PROOF,
]);

const FORBIDDEN_RENDERER_ROUTE_HEADERS = [
  "x-talos-route-operation",
  "x-talos-source-peer",
  HEADER_NEGOTIATED_NATIVE_FALLBACK,
  HEADER_DEVICE_KEY_ID,
  HEADER_ROUTE_SESSION_TOKEN,
  HEADER_ROUTE_DEVICE_PROOF,
];

export interface DesktopComputerRoutesOptions {
  runtime: DesktopAppServerController;
  getToken: () => string | null | undefined;
  getUserId: () => string | null | undefined;
  computerRoutes: Omit<BrowserComputerRoutesOptions, "alternateFetch">;
  /** Optional transport override for hermetic main-process testing. */
  alternateTransportFetch?: typeof globalThis.fetch;
}

export interface DesktopIpcComputerRoutesOptions {
  media?: RouteMedia;
  openDirectSocket?: (url: string) => WebSocket;
  accountSignal?: AbortSignal;
  /** Trusted main-process credential authority; renderer tokens are never trusted. */
  getToken: () => string | null | undefined;
  getUserId: () => string | null | undefined;
  computerRoutes: Omit<BrowserComputerRoutesOptions, "alternateFetch">;
  alternateTransportFetch?: typeof globalThis.fetch;
}

function isTimeoutFailure(error: unknown, reason?: unknown): boolean {
  for (const candidate of [error, reason]) {
    if (!(candidate instanceof Error)) continue;
    if (candidate.name === "TimeoutError") return true;
    const code = (candidate as { code?: unknown }).code;
    if (typeof code === "string" && code.includes("TIMEOUT")) return true;
  }
  return false;
}

function isApprovedAlternateOrigin(origin: string): boolean {
  try {
    validateHttpsOrigin(origin, "direct");
    return true;
  } catch {
    try {
      validateHttpsOrigin(origin, "tunnel");
      return true;
    } catch {
      return false;
    }
  }
}

/**
 * Trusted main-process fetch for restricted Direct and Tunnel origins.
 * Validates the destination origin, strips all Cloud/Native headers,
 * enforces redirect: "manual" (rejecting 3xx) and credentials: "omit",
 * and never accepts renderer-controlled destinations.
 */
function createDesktopAlternateFetch(
  baseFetch: typeof globalThis.fetch,
): typeof globalThis.fetch {
  return async (input, init) => {
    const rawUrl = input instanceof Request ? input.url : String(input);
    const url = new URL(rawUrl);
    if (!isApprovedAlternateOrigin(url.origin) || !url.pathname.startsWith("/v1/")) {
      throw new RouteSelectionError(
        "originOrPeerMismatch",
        "Desktop trusted bridge rejected unapproved alternate route URL.",
      );
    }

    const incoming = new Headers(input instanceof Request ? input.headers : init?.headers);
    const sanitized = new Headers();
    for (const [key, value] of incoming.entries()) {
      const lower = key.toLowerCase();
      if (ALLOWED_ALTERNATE_HEADERS.has(lower)) {
        sanitized.set(lower, value);
      }
    }

    const response = await baseFetch(url.toString(), {
      method: init?.method ?? (input instanceof Request ? input.method : "GET"),
      headers: sanitized,
      body: init?.body,
      signal: init?.signal,
      redirect: "manual",
      credentials: "omit",
    });
    if (response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400)) {
      throw new RouteSelectionError("redirectRejected", "Desktop trusted bridge rejected redirect.");
    }
    return response;
  };
}

/**
 * Main-process Desktop client integrating `ComputerConnectionManager` with the
 * fixed Connections origin (`serverFetch`) and isolated Direct/Tunnel ingress.
 * Keeps all privileged routing, secrets, and redirects out of the renderer.
 */
function createDesktopComputerRoutesClient(options: DesktopComputerRoutesOptions) {
  const controlFetch = serverFetch(options.runtime, { allowNegotiatedRouteHeaders: true, expectedOrigin: options.computerRoutes.issuer });
  const alternateFetch = createDesktopAlternateFetch(
    options.alternateTransportFetch ?? globalThis.fetch.bind(globalThis),
  );
  return createBrowserTalosClient({
    baseUrl: DESKTOP_CLOUD_ORIGIN,
    fetch: controlFetch,
    getToken: options.getToken,
    getUserId: options.getUserId,
    computerRoutes: {
      ...options.computerRoutes,
      alternateFetch,
    },
  });
}

// A queue-list body carries only a session identifier. Bound renderer input before parsing it.
async function readQueueTarget(request: Request): Promise<string> {
  const reader = request.body?.getReader();
  if (!reader) return "";
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let remaining = 1024;
  let text = "";
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) return text + decoder.decode();
      remaining -= value.byteLength;
      if (remaining < 0) throw new RouteSelectionError("operationNotAllowed", "Queue read body too large.");
      text += decoder.decode(value, { stream: true });
    }
  } finally {
    void reader.cancel().catch(() => {});
  }
}

/**
 * Opt-in `talos-cloud://` protocol handler for Electron main IPC registration.
 * Routes scoped product requests through the trusted bridge's
 * `ComputerConnectionManager`, blocks renderer-forged route headers, and
 * invalidates auth state before forwarding `POST /v1/auth/logout`.
 */
export function createDesktopCloudRouteFetch(
  runtime: DesktopAppServerController,
  fallbackCloudFetch: typeof fetch,
  options: DesktopIpcComputerRoutesOptions,
) {
  const controlFetch = serverFetch(runtime, { allowNegotiatedRouteHeaders: true, expectedOrigin: options.computerRoutes.issuer });
  const alternateFetch = createDesktopAlternateFetch(
    options.alternateTransportFetch ?? globalThis.fetch.bind(globalThis),
  );
  const client = createDesktopComputerRoutesClient({
    runtime,
    getToken: options.getToken,
    getUserId: options.getUserId,
    computerRoutes: options.computerRoutes,
    alternateTransportFetch: options.alternateTransportFetch,
  });
  const registry = client.computerRoutes!;

  const routeFetch: typeof fetch = async (input, init) => {
    const request = new Request(input, init);
    const url = new URL(request.url);
    if (url.protocol + "//" + url.host !== DESKTOP_CLOUD_ORIGIN) {
      throw new Error("Invalid Desktop Server resource.");
    }
    for (const forbidden of FORBIDDEN_RENDERER_ROUTE_HEADERS) {
      if (request.headers.has(forbidden)) {
        return Response.json(
          { status: "error", error: { code: "invalidRequest", message: "Forbidden renderer routing header.", localization: null } },
          { status: 400 },
        );
      }
    }

    if (request.method === "POST" && url.pathname === "/v1/auth/logout") {
      registry.invalidateAuth();
      return fallbackCloudFetch(request);
    }

    const computerId = request.headers.get("x-talos-computer")?.trim();
    if (!computerId) {
      const match = request.method === "DELETE" && /^\/v1\/connections\/devices\/([^/]+)$/.exec(url.pathname);
      if (!match) return fallbackCloudFetch(request);
      let key: string;
      try {
        key = decodeURIComponent(match[1]);
      } catch {
        return fallbackCloudFetch(request);
      }
      const response = await fallbackCloudFetch(request);
      if (response.ok) {
        const currentKey = options.computerRoutes.deviceProof.getDeviceKeyId();
        if (!currentKey || currentKey === key) {
          registry.invalidateAuth();
        }
      }
      return response;
    }

    // Require trusted main-process token & userId; reject missing/mismatched renderer auth before dispatch.
    const trustedToken = options.getToken()?.trim() ?? "";
    const trustedUserId = options.getUserId()?.trim() ?? "";
    const authHeader = request.headers.get("authorization");
    const rendererBearer = authHeader?.startsWith("Bearer ") ? authHeader.slice("Bearer ".length).trim() : "";
    if (!trustedToken || !trustedUserId || !rendererBearer || rendererBearer !== trustedToken) {
      return Response.json(
        { status: "error", error: { code: "unauthenticated", message: "Renderer credentials do not match active desktop account.", localization: null } },
        { status: 401 },
      );
    }

    try {
      const requestSignal = combineAbortSignals([options.accountSignal, request.signal]);
      if (options.accountSignal?.aborted) {
        throw new RouteSelectionError("accessRevoked", "The desktop account changed.");
      }
      const queueList = request.method === "POST" && url.pathname === QUEUE_LIST_PATH && !url.search;
      const body = queueList ? await readQueueTarget(request) : undefined;
      if (options.accountSignal?.aborted || trustedToken !== options.getToken()?.trim() || trustedUserId !== options.getUserId()?.trim()) {
        throw new RouteSelectionError("accessRevoked", "The desktop account changed.");
      }
      const read = restrictedSessionRead(request.method, url, body);
      const scope = read ?? {
        sessionId: "@computer", operation: "computerRequest" as const, path: url.pathname + url.search,
      };
      const manager = registry.forComputer(computerId);
      const binding = await manager.selectRoute(scope.sessionId, scope.operation, requestSignal);
      const scopedSignal = combineAbortSignals([binding.scopeSignal, requestSignal]);
      const bytes = queueList ? body : request.body ? await request.arrayBuffer() : undefined;
      if (options.accountSignal?.aborted) {
        throw new RouteSelectionError("accessRevoked", "The desktop account changed.");
      }
      binding.assertActive();
      if (binding.kind === "direct" || binding.kind === "tunnel") {
        const target = binding.origin! + scope.path;
        const headers = new Headers({ [HEADER_ROUTE_SESSION_TOKEN]: binding.session!.sessionToken });
        for (const name of ["accept", "range", "content-type"]) {
          const value = request.headers.get(name);
          if (value && (!read || name === "accept")) headers.set(name, value);
        }
        let init: RequestInit = { method: "GET", headers, signal: scopedSignal };
        if (read) {
          headers.set(HEADER_ROUTE_DEVICE_PROOF, await binding.signRequestProof!(scope.path));
        } else {
          headers.set("x-talos-route-operation", "computerRequest");
          init = await signedRequest(target, { ...init, method: request.method, body: bytes }, binding.signRequestProof!);
        }
        binding.assertActive();
        let response: Response;
        try {
          response = await alternateFetch(target, init);
        } catch (error) {
          if (!request.signal.aborted || isTimeoutFailure(error, request.signal.reason)) {
            manager.evictSession(binding.session!.routeSessionId, scope.sessionId);
          }
          throw error;
        }
        if (
          response.status === 401 ||
          response.status === 403 ||
          response.status === 409 ||
          response.status === 410 ||
          isRouteDrainingConflictResponse(response.status, response.headers)
        ) {
          manager.evictSession(binding.session!.routeSessionId, scope.sessionId);
        }
        binding.assertActive();
        if (url.pathname === "/v1/desktop/open" && request.method === "POST" && response.ok) {
          if (!options.media) throw new RouteSelectionError("operationNotAllowed", "Desktop media is unavailable.");
          return options.media.prepare(response, binding, trustedToken, undefined, options.openDirectSocket, {
            userId: trustedUserId,
            signal: options.accountSignal,
            getToken: options.getToken,
            getUserId: options.getUserId,
          });
        }
        return response;
      }

      const headers = new Headers(request.headers);
      headers.set("authorization", `Bearer ${trustedToken}`);
      for (const [name, value] of Object.entries(binding.nativeHeaders ?? {})) headers.set(name, value);
      if (!binding.signNativeRequest && !options.computerRoutes.policy?.allowStandalone) {
        throw new RouteSelectionError("upgradeRequired", "A Native device signer is required.", "native");
      }
      const native = { method: request.method, body: bytes, headers, signal: scopedSignal };
      const init = binding.signNativeRequest
        ? await signedRequest(request.url, native, binding.signNativeRequest)
        : native;
      binding.assertActive();
      const response = await controlFetch(request.url, init);
      binding.assertActive();
      if (binding.signNativeRequest && url.pathname === "/v1/desktop/open" && request.method === "POST" && response.ok) {
        if (!options.media) throw new RouteSelectionError("operationNotAllowed", "Desktop media is unavailable.");
        return options.media.prepare(response, binding, trustedToken, await controlFetch.desktopSocket(), undefined, {
          userId: trustedUserId,
          signal: options.accountSignal,
          getToken: options.getToken,
          getUserId: options.getUserId,
        });
      }
      return response;
    } catch (error) {
      if (error instanceof RouteSelectionError) {
        const status = error.kind === "unauthenticated" ? 401 : 403;
        return Response.json(
          { status: "error", error: { code: "permissionDenied", message: "Computer route rejected request.", localization: null } },
          { status },
        );
      }
      throw error;
    }
  };
  return Object.assign(routeFetch, {
    invalidateAuth: () => registry.invalidateAuth(),
    notifyNetworkChange: () => registry.notifyNetworkChange(),
  });
}
