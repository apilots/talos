import { prepareDesktopSocket } from "./desktop-route";
import { readProductResponse } from "./response";
import { computerRequestBinding, deviceAccessBinding, raceAbort, reportBufferedUpload, signedRequest } from "./signed-request";
import { EventStreamContentType, fetchEventSource } from "@microsoft/fetch-event-source";
import {
  combineAbortSignals,
  ComputerConnectionRegistry,
  HEADER_DEVICE_KEY_ID,
  HEADER_ROUTE_DEVICE_PROOF,
  HEADER_ROUTE_SESSION_TOKEN,
  isRouteDrainingConflictResponse,
  parseTalosApiErrorBody,
  parseTalosJson,
  RouteSelectionError,
  TalosApiError,
  TalosHttpError,
  unwrapTalosApiResponse,
  type AcquireRouteDemandRequest,
  type AcquireRouteDemandResponse,
  type ActiveRouteSessionCredentials,
  type AlternateRequestContext,
  type ClientNegotiationPolicy,
  type ComputerConnectionManagerConfig,
  type CreateRouteSessionRequest,
  type CreateRouteSessionResponse,
  type DeviceProofProvider,
  type DesktopViewGrant,
  type ExtendedServerCapabilities,
  type HttpRequestOptions,
  type IssueRouteGrantRequest,
  type IssueRouteGrantResponse,
  type LanPlatformAdapter,
  type ReleaseRouteDemandResponse,
  type ResolveComputerRouteRequest,
  type ResolveComputerRouteResponse,
  type RouteControlTransport,
  type RouteEndpointDescriptor,
  type RouteSessionChallengeRequest,
  type RouteSessionChallengeResponse,
  type RouteSessionTransport,
  type StreamRequestOptions,
} from "@talos/sdk-core";

export interface BrowserComputerRoutesOptions {
  prepareMode?: ComputerConnectionManagerConfig["prepareMode"];
  onInvalidateAuth?: ComputerConnectionManagerConfig["onInvalidateAuth"];
  issuer?: string;
  policy?: Partial<ClientNegotiationPolicy>;
  platform: LanPlatformAdapter;
  deviceProof: DeviceProofProvider;
  nowMs?: () => number;
  coldProbeBudgetMs?: number;
  reachabilitySuppressionMs?: number;
  operationDeadlineMs?: number;
  maxDemandAttempts?: number;
  createNonce?: () => string;
  /** Optional separate fetch for alternate Direct/Tunnel origins. */
  alternateFetch?: typeof globalThis.fetch;
}

interface TransportAuthSource {
  baseUrl: string;
  getToken?: () => string | null | undefined;
  getUserId?: () => string | null | undefined;
  fetch?: typeof globalThis.fetch;
}

function httpErrorFromResponse(method: string, url: string, status: number, statusText: string, body: string): Error {
  const apiError = parseTalosApiErrorBody(body);
  if (apiError) return new TalosApiError(apiError);
  return new TalosHttpError({ method, url, status, statusText, body });
}

async function readEnvelope<T>(response: Response, url: string, method: string): Promise<T> {
  if (response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400)) {
    throw new RouteSelectionError("redirectRejected", "HTTP redirect is forbidden on route control/ingress.");
  }
  const body = await response.text();
  if (!response.ok) {
    // Preserve the grant conflict metadata for the manager's bounded Tunnel reopen.
    if (method === "POST" && new URL(url).pathname.endsWith("/grants")
      && isRouteDrainingConflictResponse(response.status, response.headers)) {
      const error = new TalosHttpError({ method, url, status: response.status, statusText: response.statusText, body });
      throw Object.assign(error, { headers: response.headers });
    }
    throw httpErrorFromResponse(method, url, response.status, response.statusText, body);
  }
  return unwrapTalosApiResponse<T>(parseTalosJson(body));
}

const TLS_ERROR_CODES = new Set([
  "CERT_HAS_EXPIRED",
  "CERT_NOT_YET_VALID",
  "CERT_REJECTED",
  "CERT_REVOKED",
  "CERT_SIGNATURE_FAILURE",
  "CERT_UNTRUSTED",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
]);

function extractErrorCode(error: unknown): string | null {
  let current: unknown = error;
  for (let depth = 0; depth < 5 && current && typeof current === "object"; depth += 1) {
    const rec = current as { code?: unknown; cause?: unknown };
    if (typeof rec.code === "string" && rec.code.length > 0) return rec.code;
    current = rec.cause;
  }
  return null;
}

function classifyAlternateTransportError(error: unknown): RouteSelectionError {
  if (error instanceof RouteSelectionError) return error;
  const code = extractErrorCode(error);
  if (code && (TLS_ERROR_CODES.has(code) || code.startsWith("ERR_TLS_"))) {
    return new RouteSelectionError("tlsVerificationFailed", "TLS verification failed on alternate ingress.");
  }
  if (code === "ECONNREFUSED") {
    return new RouteSelectionError("connectionRefused", "Alternate ingress refused TCP connection.");
  }
  if (code === "ENETUNREACH" || code === "EHOSTUNREACH") {
    return new RouteSelectionError("noLocalRoute", "No local network route to alternate ingress.");
  }
  // Generic browser TypeError (CORS, redirect, TLS, or unknown transport failure) must fail closed.
  return new RouteSelectionError("ambiguousPlatformError", "Alternate ingress transport failed ambiguously.");
}

function mapAlternateHttpFailure(status: number, body: string): RouteSelectionError {
  if (status >= 300 && status < 400) {
    return new RouteSelectionError("redirectRejected", "Redirect rejected on alternate ingress.");
  }
  if (status === 401) {
    return new RouteSelectionError("unauthenticated", "Alternate ingress rejected session credentials.");
  }
  if (status === 403) {
    return new RouteSelectionError("accessDenied", "Alternate ingress denied operation.");
  }
  if (status === 409) {
    return new RouteSelectionError("conflictingRouteMode", "Alternate ingress rejected conflicting state.");
  }
  if (status === 410) {
    return new RouteSelectionError("grantInvalidOrConsumed", "Alternate ingress grant or session expired.");
  }
  const apiErr = parseTalosApiErrorBody(body);
  if (apiErr?.code === "unauthenticated") {
    return new RouteSelectionError("unauthenticated", "Alternate ingress rejected session credentials.");
  }
  if (apiErr?.code === "permissionDenied") {
    return new RouteSelectionError("accessDenied", "Alternate ingress denied operation.");
  }
  if (apiErr?.code === "resourceExpired") {
    return new RouteSelectionError("grantInvalidOrConsumed", "Alternate ingress grant or session expired.");
  }
  if (apiErr?.code === "conflict") {
    return new RouteSelectionError("conflictingRouteMode", "Alternate ingress rejected conflicting state.");
  }
  if (apiErr?.code === "invalidRequest") {
    return new RouteSelectionError("operationNotAllowed", "Alternate ingress rejected invalid operation.");
  }
  // Any received HTTP error from challenge/session endpoints must fail closed, never trigger public fallback.
  return new RouteSelectionError("ambiguousPlatformError", "Alternate ingress returned an unexpected HTTP error.");
}

async function fetchNoRedirect(
  fetchImpl: typeof globalThis.fetch,
  url: string,
  init: RequestInit,
  classifyTransport = false,
): Promise<Response> {
  let response: Response;
  try {
    response = await fetchImpl(url, { ...init, redirect: "manual", credentials: "omit" });
  } catch (error) {
    if (init.signal?.aborted) throw error;
    if (classifyTransport) throw classifyAlternateTransportError(error);
    throw error;
  }
  if (response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400)) {
    throw new RouteSelectionError("redirectRejected", "HTTP redirect is forbidden.");
  }
  return response;
}

// Keep provenance out of wire objects. The manager validates each resolve before
// passing these exact descriptor objects to the platform for a challenge.
const resolvedKeys = new WeakMap<RouteEndpointDescriptor, { computerId: string; origin: string; key: string }>();

export function resolvedHostKey(descriptor: RouteEndpointDescriptor, computerId: string, origin: string) {
  const trust = resolvedKeys.get(descriptor);
  return trust?.computerId === computerId && trust.origin === origin ? trust.key : undefined;
}

function createBrowserRouteControlTransport(source: TransportAuthSource, options: BrowserComputerRoutesOptions): RouteControlTransport {
  const device = options.deviceProof;
  const base = source.baseUrl.replace(/\/$/, "");
  const fetchImpl = source.fetch ?? globalThis.fetch.bind(globalThis);

  const send = async <T>(
    method: "GET" | "POST" | "DELETE",
    path: string,
    body?: unknown,
    signal?: AbortSignal,
    includeAuth = true,
    extraHeaders?: Record<string, string>,
    proof?: { computerId: string; deviceKeyId: string; resolve?: boolean },
  ): Promise<T> => {
    const url = `${base}${path}`;
    const token = includeAuth ? source.getToken?.() : null;
    const userId = includeAuth ? source.getUserId?.() : undefined;
    const headers: Record<string, string> = { ...extraHeaders };
    if (body !== undefined) headers["Content-Type"] = "application/json";
    if (token) headers.Authorization = `Bearer ${token}`;
    const serialized = body !== undefined ? JSON.stringify(body) : undefined;
    const abortAsRouteError = () =>
      signal?.reason instanceof RouteSelectionError
        ? signal.reason
        : new RouteSelectionError("accessRevoked", "Operation aborted.");
    const assertProofIdentity = () => {
      if (!proof) return;
      if (signal?.aborted) throw abortAsRouteError();
      if (
        source.getToken?.() !== token ||
        source.getUserId?.() !== userId ||
        device.getDeviceKeyId() !== proof.deviceKeyId
      ) {
        throw new RouteSelectionError("accessRevoked", "Device credentials changed.");
      }
    };
    if (proof?.resolve) {
      if (!device.signNativeRequest) {
        throw new RouteSelectionError("upgradeRequired", "A Native device signer is required.");
      }
      const endpoint = base === "talos-cloud://server" && source.fetch ? options.issuer : base;
      if (!token || !endpoint || new URL(endpoint).protocol !== "https:") {
        throw new RouteSelectionError("unauthenticated", "Automatic device access requires authenticated HTTPS.");
      }
      try {
        headers[HEADER_ROUTE_DEVICE_PROOF] = await raceAbort(
          device.signNativeRequest(proof.computerId, await deviceAccessBinding(token)),
          signal,
        );
      } catch (error) {
        if (signal?.aborted) throw abortAsRouteError();
        throw error;
      }
    } else if (proof) {
      if (!device.signNativeRequest) {
        throw new RouteSelectionError("upgradeRequired", "A Native device signer is required.");
      }
      const target = new URL(url);
      const binding = await computerRequestBinding(method, target.pathname + target.search,
        new TextEncoder().encode(serialized), new Headers(headers));
      try {
        headers[HEADER_ROUTE_DEVICE_PROOF] = await raceAbort(
          device.signNativeRequest(proof.computerId, binding),
          signal,
        );
      } catch (error) {
        if (signal?.aborted) throw abortAsRouteError();
        throw error;
      }
    }
    assertProofIdentity();
    const response = await fetchNoRedirect(fetchImpl, url, {
      method,
      headers,
      body: serialized,
      signal,
    });
    assertProofIdentity();
    return readEnvelope<T>(response, url, method);
  };

  return {
    readCapabilities: (signal) => send<ExtendedServerCapabilities>("GET", "/v1/capabilities", undefined, signal, false),
    async resolveComputer(computerId, request: ResolveComputerRouteRequest, signal) {
      const automatic = request.deviceKeyId.startsWith("ed25519-pub:");
      const response = await send<ResolveComputerRouteResponse>(
        "POST",
        `/v1/computers/${encodeURIComponent(computerId)}/resolve`,
        request,
        signal,
        true,
        undefined,
        automatic ? { computerId, deviceKeyId: request.deviceKeyId, resolve: true } : undefined,
      );
      if (automatic && typeof response.hostVerificationKey === "string") {
        for (const descriptor of [response.direct, response.publicForwarder?.descriptor]) {
          if (descriptor?.origin && descriptor.kind !== "native") {
            resolvedKeys.set(descriptor, { computerId: response.computerId, origin: descriptor.origin, key: response.hostVerificationKey });
          }
        }
      }
      return response;
    },
    acquireDemand: (computerId, request: AcquireRouteDemandRequest, signal) =>
      send<AcquireRouteDemandResponse>(
        "POST",
        `/v1/computers/${encodeURIComponent(computerId)}/demand`,
        request,
        signal,
        true,
        undefined,
        { computerId, deviceKeyId: request.deviceKeyId },
      ),
    releaseDemand: (computerId, demandId, deviceKeyId, signal) =>
      send<ReleaseRouteDemandResponse>(
        "DELETE",
        `/v1/computers/${encodeURIComponent(computerId)}/demand/${encodeURIComponent(demandId)}`,
        undefined,
        signal,
        true,
        { [HEADER_DEVICE_KEY_ID]: deviceKeyId },
        { computerId, deviceKeyId },
      ),
    issueGrant: (computerId, request: IssueRouteGrantRequest, signal) =>
      send<IssueRouteGrantResponse>(
        "POST",
        `/v1/computers/${encodeURIComponent(computerId)}/grants`,
        request,
        signal,
      ),
  };
}

/** Once the server replied, a stalled body cannot prove LAN unreachability. */
async function readHandshakeBody(response: Response, signal?: AbortSignal): Promise<string> {
  const reader = response.body?.getReader();
  const decoder = new TextDecoder();
  let text = "";
  let remaining = 64 * 1024;
  try {
    while (reader) {
      const { value, done } = await raceAbort(reader.read(), signal);
      if (done) break;
      remaining -= value.byteLength;
      if (remaining < 0) throw new RangeError("Oversized route handshake.");
      text += decoder.decode(value, { stream: true });
    }
    text += decoder.decode();
  } catch (error) {
    void reader?.cancel(error).catch(() => undefined);
    if (response.ok) {
      throw new RouteSelectionError("ambiguousPlatformError", "Incomplete alternate handshake.");
    }
  } finally {
    reader?.releaseLock();
  }
  if (!response.ok) throw mapAlternateHttpFailure(response.status, text);
  return text;
}

/**
 * Credential-isolated transport for restricted Direct and Tunnel ingress.
 * Never sends Cloud bearer tokens, cookies, or triggers Native /v1/user bootstrap.
 */
function createBrowserAlternateTransport(
  fetchImpl: typeof globalThis.fetch,
): RouteSessionTransport {
  return {
    async sendChallenge(
      origin: string,
      body: RouteSessionChallengeRequest,
      signal?: AbortSignal,
    ): Promise<RouteSessionChallengeResponse> {
      const url = `${origin}/v1/route-sessions/challenge`;
      const response = await fetchNoRedirect(fetchImpl, url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal,
      }, true);
      const text = await readHandshakeBody(response, signal);
      return unwrapTalosApiResponse<RouteSessionChallengeResponse>(parseTalosJson(text));
    },

    async createSession(
      origin: string,
      body: CreateRouteSessionRequest,
      signal?: AbortSignal,
    ): Promise<CreateRouteSessionResponse> {
      const url = `${origin}/v1/route-sessions`;
      const response = await fetchNoRedirect(fetchImpl, url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal,
      }, true);
      const text = await readHandshakeBody(response, signal);
      return unwrapTalosApiResponse<CreateRouteSessionResponse>(parseTalosJson(text));
    },

    async request<T>(
      origin: string,
      pathWithQuery: string,
      session: ActiveRouteSessionCredentials,
      context: AlternateRequestContext,
      options?: HttpRequestOptions,
    ): Promise<T> {
      const url = `${origin}${pathWithQuery}`;
      const method = options?.method ?? "GET";
      const requestSignal = combineAbortSignals([context.scopeSignal, options?.signal]);
      context.assertActive();
      const headers = new Headers({ [HEADER_ROUTE_SESSION_TOKEN]: session.sessionToken });
      const request: RequestInit = { method, signal: requestSignal, headers, body: options?.body };
      if (context.operation === "computerRequest") {
        headers.set("x-talos-route-operation", context.operation);
        if (typeof options?.body === "string") headers.set("content-type", "application/json");
        const range = new Headers(options?.headers).get("range");
        if (range) headers.set("range", range);
        Object.assign(request, await signedRequest(url, request, context.signRequestProof, options?.onUploadProgress));
      } else {
        headers.set(HEADER_ROUTE_DEVICE_PROOF, await context.signRequestProof(pathWithQuery));
      }
      context.assertActive();
      let response: Response;
      try {
        response = await fetchNoRedirect(fetchImpl, url, request, true);
      } catch (error) {
        if (context.scopeSignal.aborted) context.assertActive();
        throw error;
      }
      context.assertActive();
      reportBufferedUpload(request.body, options?.onUploadProgress);
      if (pathWithQuery === "/v1/desktop/open" && method === "POST") {
        const grant = await readEnvelope<DesktopViewGrant>(response, url, method);
        return await prepareDesktopSocket(grant, { ...context, origin, sessionToken: session.sessionToken }) as T;
      }
      return readProductResponse(response, options, () => readEnvelope<T>(response, url, method));
    },

    async stream(
      origin: string,
      pathWithQuery: string,
      session: ActiveRouteSessionCredentials,
      context: AlternateRequestContext,
      options: StreamRequestOptions,
      onMessage: (data: string, event?: string) => void,
      onError?: (error: Error) => void,
    ): Promise<void> {
      const streamSignal = combineAbortSignals([context.scopeSignal, options.signal]);
      if (streamSignal.aborted) return;
      context.assertActive();
      const url = `${origin}${pathWithQuery}`;
      try {
        await fetchEventSource(url, {
          fetch: async (_input, init) => {
            context.assertActive();
            const requestUrl = new URL(url);
            const incoming = new Headers(init?.headers);
            const lastEventId = incoming.get("last-event-id");
            if (lastEventId) requestUrl.searchParams.set("after_event_id", lastEventId);
            const exactRequestPath = `${requestUrl.pathname}${requestUrl.search}`;
            const deviceProof = await context.signRequestProof(exactRequestPath);
            context.assertActive();
            const headers = new Headers();
            headers.set("Accept", EventStreamContentType);
            headers.set(HEADER_ROUTE_SESSION_TOKEN, session.sessionToken);
            headers.set(HEADER_ROUTE_DEVICE_PROOF, deviceProof);
            // The signed query carries the cursor. Restricted CORS excludes Last-Event-ID.
            const response = await fetchNoRedirect(fetchImpl, requestUrl.toString(), { ...init, headers }, true);
            context.assertActive();
            return response;
          },
          method: options.method ?? "GET",
          body: options.body,
          signal: streamSignal,
          headers: {
            Accept: EventStreamContentType,
          },
          async onopen(response) {
            if (streamSignal.aborted) return;
            context.assertActive();
            const contentType = response.headers.get("content-type");
            if (response.ok && contentType?.startsWith(EventStreamContentType)) {
              options.onOpen?.();
              return;
            }
            const body = await response.text();
            throw httpErrorFromResponse(options.method ?? "GET", url, response.status, response.statusText, body);
          },
          onmessage(event) {
            if (streamSignal.aborted) return;
            context.assertActive();
            if (event.data) onMessage(event.data, event.event);
          },
          onerror(error) {
            throw error;
          },
        });
      } catch (error) {
        const err = error instanceof Error ? error : new Error("Unknown stream error.");
        onError?.(err);
        throw err;
      }
    },
  };
}

export function createBrowserComputerConnectionRegistry(
  source: TransportAuthSource,
  options: BrowserComputerRoutesOptions,
): ComputerConnectionRegistry {
  const control = createBrowserRouteControlTransport(source, options);
  // Never default alternateFetch to source.fetch (which may carry Control auth/bindings).
  const altFetch = options.alternateFetch ?? globalThis.fetch.bind(globalThis);
  const alternateTransport = createBrowserAlternateTransport(altFetch);
  return new ComputerConnectionRegistry({
    issuer: options.issuer ?? source.baseUrl.replace(/\/$/, ""),
    getAccountId: () => source.getUserId?.(),
    policy: options.policy,
    prepareMode: options.prepareMode,
    onInvalidateAuth: options.onInvalidateAuth,
    control,
    alternateTransport,
    platform: options.platform,
    deviceProof: options.deviceProof,
    nowMs: options.nowMs,
    coldProbeBudgetMs: options.coldProbeBudgetMs,
    reachabilitySuppressionMs: options.reachabilitySuppressionMs,
    operationDeadlineMs: options.operationDeadlineMs,
    maxDemandAttempts: options.maxDemandAttempts,
    createNonce: options.createNonce,
  });
}
