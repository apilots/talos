import type { HttpRequestOptions, StreamRequestOptions } from "../adapters";
import type {
  ComputerRouteCapabilities as GeneratedComputerRouteCapabilities,
  ServerCapabilities as GeneratedServerCapabilities,
} from "../generated/app-protocol";

export const COMPUTER_ROUTES_PROTOCOL_V1 = 1;
export const LAN_DIRECT_PROTOCOL_V1 = 1;
export const NATIVE_CONTROL_PROTOCOL_V1 = 1;
export const MAX_ROUTE_DESCRIPTOR_CACHE_SECS = 30;
export const MAX_ROUTE_GRANT_TTL_SECS = 30;
export const MAX_ROUTE_SESSION_TTL_SECS = 300;
export const DEFAULT_COLD_PROBE_BUDGET_MS = 150;
export const DEFAULT_REACHABILITY_SUPPRESSION_MS = 30_000;
export const DEFAULT_OPERATION_DEADLINE_MS = 30_000;

export const HEADER_NEGOTIATED_NATIVE_FALLBACK = "x-talos-route-fallback";
export const HEADER_DEVICE_KEY_ID = "x-talos-device-key";
export const HEADER_ROUTE_DRAINING = "x-talos-route-draining";
export const HEADER_ROUTE_SESSION_TOKEN = "x-talos-route-session";
export const HEADER_ROUTE_DEVICE_PROOF = "x-talos-device-proof";
export const NATIVE_FALLBACK_LAN_MISS = "lan-miss";

export type PublicForwarderKind = "native" | "cloudflare";
export type RouteKind = "native" | "direct" | "tunnel";
export type RouteReadiness = "wakeable" | "starting" | "ready" | "draining" | "unavailable";
export type RouteOperation =
  | "computerRequest"
  | "sessionDetailRead"
  | "sessionActiveTurnRead"
  | "sessionQueueRead"
  | "sessionHistoryRead"
  | "sessionEventsSubscribe"
  | "sessionTimelineRecoveryRead";

export type ComputerRouteCapabilities = GeneratedComputerRouteCapabilities;

export type ExtendedServerCapabilities = GeneratedServerCapabilities;

export interface ClientNegotiationPolicy {
  supportedVersions: number[];
  supportedLanDirectVersions?: number[];
  supportedNativeControlVersions?: number[];
  allowLegacyNative: boolean;
  allowStandalone: boolean;
}

export type NegotiatedRouteMode =
  | {
      mode: "routeAware";
      protocolVersion: number;
      publicForwarder: PublicForwarderKind;
      lanDirectVersion: number | null;
      nativeControlVersion: number | null;
    }
  | { mode: "legacyNative" }
  | { mode: "standalone" };

export interface RouteEndpointDescriptor {
  routeId: string;
  kind: RouteKind;
  revision: number;
  hostIncarnation: string;
  capabilities: RouteOperation[];
  expiresAt: number;
  origin?: string | null;
  hostKeyRef?: string | null;
}

export interface PublicRouteState {
  provider: PublicForwarderKind;
  readiness: RouteReadiness;
  descriptor?: RouteEndpointDescriptor | null;
}

export interface ResolveComputerRouteRequest {
  targetSessionId: string;
  operations: RouteOperation[];
  lanDirectVersion?: number | null;
  deviceKeyId: string;
}

export interface ResolveComputerRouteResponse {
  hostVerificationKey?: string | null;
  computerId: string;
  authorityEpoch: string;
  deploymentRevision: number;
  publicForwarder: PublicRouteState;
  direct?: RouteEndpointDescriptor | null;
  resolvedAt: number;
  expiresAt: number;
}

export interface AcquireRouteDemandRequest {
  clientRequestId: string;
  deviceKeyId: string;
  targetSessionId: string;
  operations: RouteOperation[];
}

export interface AcquireRouteDemandResponse {
  demandId: string;
  computerId: string;
  readiness: RouteReadiness;
  expiresAt: number;
  retryAfterMs: number;
}

export interface ReleaseRouteDemandResponse {
  demandId: string;
  released: boolean;
}

export interface IssueRouteGrantRequest {
  routeId: string;
  kind: Exclude<RouteKind, "native">;
  origin: string;
  hostIncarnation: string;
  authorityEpoch: string;
  bindingRevision: number;
  deploymentRevision: number;
  deviceKeyId: string;
  targetSessionId: string;
  operations: RouteOperation[];
}

export interface IssueRouteGrantResponse {
  grantToken: string;
  grantId: string;
  authorityEpoch: string;
  routeId: string;
  routeKind: Exclude<RouteKind, "native">;
  issuedAt: number;
  expiresAt: number;
}

export interface RouteSessionChallengeRequest {
  clientNonce: string;
  intendedOrigin: string;
  computerId: string;
  hostIncarnation: string;
  routeId: string;
  bindingRevision: number;
}

export interface RouteSessionChallengeResponse {
  challengeId: string;
  clientNonce: string;
  computerId: string;
  hostIncarnation: string;
  routeId: string;
  bindingRevision: number;
  hostKeyRef: string;
  hostProof: string;
  expiresAt: number;
}

export interface CreateRouteSessionRequest {
  challengeId: string;
  grantToken: string;
  deviceKeyId: string;
  deviceProof: string;
}

export interface CreateRouteSessionResponse {
  routeSessionId: string;
  sessionToken: string;
  decisionId: string;
  routeId: string;
  routeKind: Exclude<RouteKind, "native">;
  allowedOperations: RouteOperation[];
  expiresAt: number;
}

export type RouteFailureClass =
  | "reachability"
  | "platformRestriction"
  | "trustFailure"
  | "authorizationFailure"
  | "policyOrContractFailure";

export type RouteFailureKind =
  | "directUnsupported"
  | "noLocalRoute"
  | "connectionRefused"
  | "reachabilityTimeout"
  | "transportLostBeforeDispatch"
  | "osLocalNetworkPermissionDenied"
  | "platformVerificationUnavailable"
  | "tlsVerificationFailed"
  | "hostProofInvalid"
  | "originOrPeerMismatch"
  | "redirectRejected"
  | "unauthenticated"
  | "accessDenied"
  | "accessRevoked"
  | "grantInvalidOrConsumed"
  | "staleAuthorityEpoch"
  | "leaseUnavailableOrExpired"
  | "freshnessExpired"
  | "operationNotAllowed"
  | "conflictingRouteMode"
  | "malformedDiscovery"
  | "incompatibleProtocolVersion"
  | "upgradeRequired"
  | "ambiguousPlatformError";

export function routeFailureClass(kind: RouteFailureKind): RouteFailureClass {
  switch (kind) {
    case "directUnsupported":
    case "noLocalRoute":
    case "connectionRefused":
    case "reachabilityTimeout":
    case "transportLostBeforeDispatch":
      return "reachability";
    case "osLocalNetworkPermissionDenied":
    case "platformVerificationUnavailable":
      return "platformRestriction";
    case "tlsVerificationFailed":
    case "hostProofInvalid":
    case "originOrPeerMismatch":
    case "redirectRejected":
      return "trustFailure";
    case "unauthenticated":
    case "accessDenied":
    case "accessRevoked":
    case "grantInvalidOrConsumed":
    case "staleAuthorityEpoch":
    case "leaseUnavailableOrExpired":
    case "freshnessExpired":
      return "authorizationFailure";
    case "operationNotAllowed":
    case "conflictingRouteMode":
    case "malformedDiscovery":
    case "incompatibleProtocolVersion":
    case "upgradeRequired":
    case "ambiguousPlatformError":
      return "policyOrContractFailure";
  }
}

export function permitsPublicFallback(kind: RouteFailureKind): boolean {
  const failureClass = routeFailureClass(kind);
  return failureClass === "reachability" || failureClass === "platformRestriction";
}

export function permitsReachabilitySuppression(kind: RouteFailureKind): boolean {
  return (
    kind === "noLocalRoute" ||
    kind === "connectionRefused" ||
    kind === "reachabilityTimeout"
  );
}

export interface RouteSelectionErrorOptions {
  routeDraining?: boolean;
  retryAfterMs?: number | null;
}

export class RouteSelectionError extends Error {
  readonly kind: RouteFailureKind;
  readonly failureClass: RouteFailureClass;
  readonly routeKind: RouteKind | null;
  readonly routeDraining: boolean;
  readonly retryAfterMs: number | null;

  constructor(
    kind: RouteFailureKind,
    message: string,
    routeKind: RouteKind | null = null,
    options?: RouteSelectionErrorOptions,
  ) {
    super(message);
    this.name = "RouteSelectionError";
    this.kind = kind;
    this.failureClass = routeFailureClass(kind);
    this.routeKind = routeKind;
    this.routeDraining = options?.routeDraining === true;
    this.retryAfterMs = options?.retryAfterMs ?? null;
  }
}

export type HeaderBag = Headers | Record<string, string | undefined> | null | undefined;

function readHeaderInsensitive(headers: HeaderBag, name: string): string | null {
  if (!headers) return null;
  if (typeof (headers as Headers).get === "function") {
    return (headers as Headers).get(name);
  }
  const lower = name.toLowerCase();
  for (const [k, v] of Object.entries(headers as Record<string, string | undefined>)) {
    if (k.toLowerCase() === lower && typeof v === "string") return v;
  }
  return null;
}

export function isRouteDrainingConflictResponse(status: number, headers: HeaderBag): boolean {
  if (status !== 503) return false;
  const raw = readHeaderInsensitive(headers, HEADER_ROUTE_DRAINING);
  return raw !== null && raw.trim() === "1";
}

export function parseRetryAfterMs(headers: HeaderBag): number | null {
  const raw = readHeaderInsensitive(headers, "retry-after");
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const secs = Number.parseInt(trimmed, 10);
  return Number.isSafeInteger(secs) && secs >= 0 ? secs * 1000 : null;
}

export function createRouteDrainingConflictError(retryAfterMs: number | null = null): RouteSelectionError {
  return new RouteSelectionError(
    "leaseUnavailableOrExpired",
    "Tunnel route is draining; pre-dispatch grant conflict.",
    "tunnel",
    { routeDraining: true, retryAfterMs },
  );
}

export interface HostProofVerificationInput {
  computerId: string;
  origin: string;
  routeKind: Exclude<RouteKind, "native">;
  descriptor: RouteEndpointDescriptor;
  challengeRequest: RouteSessionChallengeRequest;
  challengeResponse: RouteSessionChallengeResponse;
}

export interface DeviceProofSigningInput {
  computerId: string;
  origin: string;
  routeKind: Exclude<RouteKind, "native">;
  challengeId: string;
  clientNonce: string;
  hostIncarnation: string;
  routeId: string;
  bindingRevision: number;
  deviceKeyId: string;
  grantId: string;
  grantToken: string;
  targetSessionId: string;
  operations: RouteOperation[];
}

export interface RequestDeviceProofSigningInput {
  routeSessionId: string;
  deviceKeyId: string;
  computerId: string;
  routeId: string;
  routeKind: Exclude<RouteKind, "native">;
  origin: string;
  /** Exact path and query string sent on the wire (e.g. "/v1/sessions/s1/events?after_event_id=ev_1"). */
  requestPath: string;
  operation: RouteOperation;
  targetSessionId: string;
}

export interface LanPlatformAdapter {
  /** Check OS permission and platform peer-verification capability before probing Direct. */
  checkDirectEligibility(computerId?: string): Promise<
    | { eligible: true }
    | { eligible: false; reason: "osLocalNetworkPermissionDenied" | "platformVerificationUnavailable" }
  >;
  /** Verify TLS/peer constraints for the resolved alternate origin before accepting a probe. */
  verifyOriginTrust?(origin: string, routeKind: Exclude<RouteKind, "native">, computerId: string, descriptor: RouteEndpointDescriptor): Promise<void>;
  /** Verify the Host's nonce-bound challenge proof against the trusted Host key reference. */
  verifyHostProof(input: HostProofVerificationInput): Promise<boolean>;
}

export interface DeviceProofProvider {
  getDeviceKeyId(): string;
  /** Required for scoped product parity on negotiated Native deployments. */
  signNativeRequest?(computerId: string, binding: string): Promise<string>;
  signDeviceProof(input: DeviceProofSigningInput): Promise<string>;
  signRequestProof(input: RequestDeviceProofSigningInput): Promise<string>;
}

export interface AlternateRequestContext {
  scopeSignal: AbortSignal;
  computerId: string;
  routeId: string;
  routeKind: Exclude<RouteKind, "native">;
  operation: RouteOperation;
  targetSessionId: string;
  signRequestProof: (exactRequestPath: string) => Promise<string>;
  assertActive: () => void;
}

export interface RouteSessionTransport {
  /** Credential-free challenge POST to an alternate origin (no Cloud bearer, no cookies, no redirects). */
  sendChallenge(
    origin: string,
    body: RouteSessionChallengeRequest,
    signal?: AbortSignal,
  ): Promise<RouteSessionChallengeResponse>;
  /** Session creation POST to an alternate origin (no Cloud bearer, no cookies, no redirects). */
  createSession(
    origin: string,
    body: CreateRouteSessionRequest,
    signal?: AbortSignal,
  ): Promise<CreateRouteSessionResponse>;
  /** Execute a scoped JSON request against an alternate origin using x-talos-route-session and x-talos-device-proof. */
  request<T>(
    origin: string,
    pathWithQuery: string,
    session: ActiveRouteSessionCredentials,
    context: AlternateRequestContext,
    options?: HttpRequestOptions,
  ): Promise<T>;
  /** Execute a scoped SSE stream against an alternate origin using x-talos-route-session and x-talos-device-proof. */
  stream(
    origin: string,
    pathWithQuery: string,
    session: ActiveRouteSessionCredentials,
    context: AlternateRequestContext,
    options: StreamRequestOptions,
    onMessage: (data: string, event?: string) => void,
    onError?: (error: Error) => void,
  ): Promise<void>;
}

export interface ActiveRouteSessionCredentials {
  routeSessionId: string;
  sessionToken: string;
  deviceKeyId: string;
}

export interface RouteControlTransport {
  readCapabilities(signal?: AbortSignal): Promise<ExtendedServerCapabilities>;
  resolveComputer(
    computerId: string,
    request: ResolveComputerRouteRequest,
    signal?: AbortSignal,
  ): Promise<ResolveComputerRouteResponse>;
  acquireDemand(
    computerId: string,
    request: AcquireRouteDemandRequest,
    signal?: AbortSignal,
  ): Promise<AcquireRouteDemandResponse>;
  releaseDemand(
    computerId: string,
    demandId: string,
    deviceKeyId: string,
    signal?: AbortSignal,
  ): Promise<ReleaseRouteDemandResponse>;
  issueGrant(
    computerId: string,
    request: IssueRouteGrantRequest,
    signal?: AbortSignal,
  ): Promise<IssueRouteGrantResponse>;
}

export interface ComputerConnectionManagerConfig {
  /** Load platform credentials only when discovery actually requires them. */
  prepareMode?: (mode: NegotiatedRouteMode, signal?: AbortSignal) => Promise<void>;
  /** Invoked by invalidateAuth() after negotiation and managers have been fenced and cleared. */
  onInvalidateAuth?: () => void;
  issuer: string;
  getAccountId: () => string | null | undefined;
  policy?: Partial<ClientNegotiationPolicy>;
  control: RouteControlTransport;
  alternateTransport: RouteSessionTransport;
  platform: LanPlatformAdapter;
  deviceProof: DeviceProofProvider;
  nowMs?: () => number;
  coldProbeBudgetMs?: number;
  reachabilitySuppressionMs?: number;
  operationDeadlineMs?: number;
  maxDemandAttempts?: number;
  createNonce?: () => string;
}

export interface SelectedRouteBinding {
  kind: RouteKind;
  origin: string | null;
  routeId: string | null;
  session: ActiveRouteSessionCredentials | null;
  /** Present only on negotiated Native fallback (never on legacy Native or alternate origins). */
  nativeHeaders?: Record<string, string>;
  signNativeRequest?: (binding: string) => Promise<string>;
  /** Present only on Direct or Tunnel routes for per-request x-talos-device-proof signing. */
  signRequestProof?: (exactRequestPath: string) => Promise<string>;
  /** Aborts when logout, account/device change, or (for Direct) network change occurs. */
  scopeSignal: AbortSignal;
  /** Recheck auth, account, device, and (for Direct) network generation before delivering results. */
  assertActive: () => void;
  authGeneration: number;
  networkGeneration: number;
}
