import {
  COMPUTER_ROUTES_PROTOCOL_V1,
  LAN_DIRECT_PROTOCOL_V1,
  MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
  NATIVE_CONTROL_PROTOCOL_V1,
  RouteSelectionError,
  type ClientNegotiationPolicy,
  type ComputerRouteCapabilities,
  type NegotiatedRouteMode,
  type ExtendedServerCapabilities,
  type PublicForwarderKind,
  type PublicRouteState,
  type ResolveComputerRouteResponse,
  type RouteEndpointDescriptor,
  type RouteKind,
  type RouteOperation,
} from "./types";

const SESSION_ID = /^(?!\.{1,2}$)[a-zA-Z0-9_.-]{1,128}$/;
const SESSION_READS = new Map<string, RouteOperation>([
  ["", "sessionDetailRead"],
  ["/active-turn", "sessionActiveTurnRead"],
  ["/message-queue", "sessionQueueRead"],
  ["/history", "sessionHistoryRead"],
  ["/events", "sessionEventsSubscribe"],
  ["/timeline/recovery", "sessionTimelineRecoveryRead"],
]);

const ROUTE_OPERATIONS = new Set<RouteOperation>([...SESSION_READS.values(), "computerRequest"]);
const ROUTE_READINESS = new Set(["wakeable", "starting", "ready", "draining", "unavailable"]);
const IPV4_RE = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;
const DNS_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

export const DEFAULT_NEGOTIATION_POLICY: ClientNegotiationPolicy = {
  supportedVersions: [COMPUTER_ROUTES_PROTOCOL_V1],
  supportedLanDirectVersions: [LAN_DIRECT_PROTOCOL_V1],
  supportedNativeControlVersions: [NATIVE_CONTROL_PROTOCOL_V1],
  allowStandalone: false,
};

/** Directory capabilities describe discovery. The selected Host checks each feature request. */
export function serverFeatures(caps?: ExtendedServerCapabilities | null) {
  let computerDirectory = false;
  if (caps && (caps.relay || caps.computerRoutes != null)) {
    try {
      const mode = negotiateComputerRoutes(caps.relay, caps.computerRoutes);
      computerDirectory = mode.mode === "routeAware";
    } catch (error) {
      if (!(error instanceof RouteSelectionError)) throw error;
      // Never classify an incompatible directory as a local computer.
    }
  }
  return {
    computerDirectory,
    localComputer: caps?.relay === false && caps.computerRoutes == null,
    sessionArtifacts: computerDirectory || caps?.sessionArtifacts === true,
    swarm: computerDirectory || caps?.swarm === true,
  };
}

function requireNonEmpty(value: unknown, message: string): string {
  if (typeof value !== "string" || value.trim().length === 0) {
    throw new RouteSelectionError("malformedDiscovery", message);
  }
  return value;
}

function validateVersionList(versions: unknown, allowEmpty: boolean): number[] {
  if (!Array.isArray(versions) || versions.length > 16) {
    throw new RouteSelectionError("malformedDiscovery", "Expected at most 16 protocol versions.");
  }
  if (!allowEmpty && versions.length === 0) {
    throw new RouteSelectionError("malformedDiscovery", "Protocol version list must not be empty.");
  }
  const seen = new Set<number>();
  const out: number[] = [];
  for (const v of versions) {
    if (typeof v !== "number" || !Number.isInteger(v) || v <= 0 || v > 0xffff_ffff) {
      throw new RouteSelectionError("malformedDiscovery", "Protocol version must be a positive integer.");
    }
    if (seen.has(v)) {
      throw new RouteSelectionError("malformedDiscovery", "Protocol version list contains duplicates.");
    }
    seen.add(v);
    out.push(v);
  }
  return out;
}

function highestCommonVersion(advertised: number[], supported: number[]): number | null {
  let best: number | null = null;
  for (const v of advertised) {
    if (supported.includes(v) && (best === null || v > best)) {
      best = v;
    }
  }
  return best;
}

export function negotiateComputerRoutes(
  relay: boolean,
  advertised: ComputerRouteCapabilities | null | undefined,
  policy: ClientNegotiationPolicy = DEFAULT_NEGOTIATION_POLICY,
): NegotiatedRouteMode {
  if (typeof relay !== "boolean") {
    throw new RouteSelectionError("malformedDiscovery", "Capabilities relay flag must be a boolean.");
  }
  if (advertised == null) {
    if (relay) {
      throw new RouteSelectionError("upgradeRequired", "Relay deployments must advertise computerRoutes.");
    }
    if (policy.allowStandalone) return { mode: "standalone" };
    throw new RouteSelectionError("upgradeRequired", "Standalone gateway mode is not permitted for a remote Computer.");
  }

  if (
    typeof advertised !== "object" ||
    Object.keys(advertised).some(key => !["versions", "lanDirectVersions", "nativeControlVersions"].includes(key))
  ) {
    throw new RouteSelectionError("malformedDiscovery", "Invalid computerRoutes capability fields.");
  }
  const versions = validateVersionList(advertised.versions, false);
  const lanDirectVersions =
    advertised.lanDirectVersions === undefined ? [] : validateVersionList(advertised.lanDirectVersions, true);
  const nativeControlVersions =
    advertised.nativeControlVersions === undefined ? [] : validateVersionList(advertised.nativeControlVersions, true);

  if (!relay && nativeControlVersions.length > 0) {
    throw new RouteSelectionError(
      "conflictingRouteMode",
      "nativeControlVersions must be omitted when relay is false.",
    );
  }

  const publicForwarder: PublicForwarderKind = relay ? "native" : "cloudflare";
  const protocolVersion = highestCommonVersion(versions, policy.supportedVersions);
  if (protocolVersion === null) {
    throw new RouteSelectionError(
      "incompatibleProtocolVersion",
      "No compatible computerRoutes protocol version was advertised.",
    );
  }

  const lanDirectVersion = highestCommonVersion(
    lanDirectVersions,
    policy.supportedLanDirectVersions ?? [],
  );
  const nativeControlVersion =
    publicForwarder === "native"
      ? highestCommonVersion(nativeControlVersions, policy.supportedNativeControlVersions ?? [])
      : null;

  return {
    mode: "routeAware",
    protocolVersion,
    publicForwarder,
    lanDirectVersion,
    nativeControlVersion,
  };
}

function isApprovedPrivateIpv4(host: string): boolean {
  const match = IPV4_RE.exec(host);
  if (!match) return false;
  const octets = match.slice(1).map(Number);
  if (octets.some((n) => n < 0 || n > 255)) return false;
  if (octets.join(".") !== host) return false;
  const [a, b] = octets;
  if (a === 10) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 168) return true;
  return false;
}

function isApprovedPrivateIpv6(host: string): boolean {
  if (!host.startsWith("[") || !host.endsWith("]")) return false;
  const inner = host.slice(1, -1).toLowerCase();
  if (inner.includes(".") || inner === "::1" || inner === "::") return false;
  const firstGroup = inner.split(":")[0] ?? "";
  if (!firstGroup) return false;
  const value = Number.parseInt(firstGroup, 16);
  if (Number.isNaN(value)) return false;
  const isUniqueLocal = (value & 0xfe00) === 0xfc00;
  const isLinkLocal = (value & 0xffc0) === 0xfe80;
  return isUniqueLocal && !isLinkLocal;
}

function isApprovedDnsHostname(host: string): boolean {
  if (
    host.length > 253 ||
    !host.includes(".") ||
    host === "localhost" ||
    host.endsWith(".localhost") ||
    host === "metadata.google.internal"
  ) {
    return false;
  }
  return host.split(".").every((label) => DNS_LABEL_RE.test(label));
}

/**
 * Strict bare https:// origin validation matching talos-rs computer_routes/origin.rs.
 * Rejects non-HTTPS, userinfo, paths/queries/fragments, backslashes, percent-encoding,
 * port 0, loopback/link-local/metadata/public IPs on Direct, and IP literals on Tunnel.
 */
export function validateHttpsOrigin(origin: string, kind: Exclude<RouteKind, "native">): void {
  if (
    typeof origin !== "string" ||
    !/^[\x21-\x7e]+$/.test(origin) ||
    !origin.startsWith("https://") ||
    origin.endsWith("/") ||
    origin.endsWith(":") ||
    origin.includes("\\") ||
    origin.includes("%") ||
    origin.includes("@") ||
    origin.includes("?") ||
    origin.includes("#")
  ) {
    throw new RouteSelectionError(
      "originOrPeerMismatch",
      "Alternate route origin must be a canonical bare https:// authority.",
      kind,
    );
  }

  let parsed: URL;
  try {
    parsed = new URL(origin);
  } catch {
    throw new RouteSelectionError("originOrPeerMismatch", "Malformed alternate route origin.", kind);
  }

  if (
    parsed.protocol !== "https:" ||
    parsed.username !== "" ||
    parsed.password !== "" ||
    parsed.pathname !== "/" ||
    parsed.search !== "" ||
    parsed.hash !== "" ||
    parsed.port === "0" ||
    parsed.origin !== origin
  ) {
    throw new RouteSelectionError(
      "originOrPeerMismatch",
      "Alternate route origin must be canonical https:// with no userinfo, path, query, fragment or port 0.",
      kind,
    );
  }

  const rawAuthority = origin.slice("https://".length);
  const rawHost = rawAuthority.startsWith("[")
    ? rawAuthority.slice(0, rawAuthority.indexOf("]") + 1)
    : (rawAuthority.split(":")[0] ?? "");

  if (parsed.hostname.startsWith("[") || rawHost.startsWith("[")) {
    if (kind !== "direct" || !isApprovedPrivateIpv6(rawHost)) {
      throw new RouteSelectionError("originOrPeerMismatch", "Disallowed IPv6 route origin.", kind);
    }
    return;
  }

  if (IPV4_RE.test(parsed.hostname) || /^\d+$/.test(rawHost) || /^0x/i.test(rawHost)) {
    if (kind !== "direct" || rawHost !== parsed.hostname || !isApprovedPrivateIpv4(rawHost)) {
      throw new RouteSelectionError("originOrPeerMismatch", "Disallowed IPv4 route origin.", kind);
    }
    return;
  }

  if (!isApprovedDnsHostname(parsed.hostname)) {
    throw new RouteSelectionError("originOrPeerMismatch", "Disallowed route origin hostname.", kind);
  }
}

export function validateOperations(operations: unknown): RouteOperation[] {
  if (!Array.isArray(operations) || operations.length === 0) {
    throw new RouteSelectionError("malformedDiscovery", "Route operation list must not be empty.");
  }
  const seen = new Set<RouteOperation>();
  const out: RouteOperation[] = [];
  for (const op of operations) {
    if (typeof op !== "string" || !ROUTE_OPERATIONS.has(op as RouteOperation)) {
      throw new RouteSelectionError("malformedDiscovery", "Unknown route operation in descriptor.");
    }
    const typed = op as RouteOperation;
    if (seen.has(typed)) {
      throw new RouteSelectionError("malformedDiscovery", "Duplicate route operation in descriptor.");
    }
    seen.add(typed);
    out.push(typed);
  }
  return out;
}

export function validateDescriptor(descriptor: RouteEndpointDescriptor): void {
  requireNonEmpty(descriptor.routeId, "descriptor.routeId must not be empty.");
  requireNonEmpty(descriptor.hostIncarnation, "descriptor.hostIncarnation must not be empty.");
  if (!Number.isInteger(descriptor.revision) || descriptor.revision <= 0 || descriptor.expiresAt <= 0) {
    throw new RouteSelectionError("malformedDiscovery", "Descriptor revision and expiresAt must be positive.");
  }
  validateOperations(descriptor.capabilities);
  if (descriptor.kind === "native") {
    if (descriptor.origin != null || descriptor.hostKeyRef != null) {
      throw new RouteSelectionError(
        "conflictingRouteMode",
        "Native descriptor must not carry an alternate origin or hostKeyRef.",
      );
    }
    return;
  }
  if (!descriptor.origin) {
    throw new RouteSelectionError("malformedDiscovery", "Alternate descriptor requires origin.");
  }
  validateHttpsOrigin(descriptor.origin, descriptor.kind);
  requireNonEmpty(descriptor.hostKeyRef, "descriptor.hostKeyRef must not be empty.");
}

function validatePublicState(state: PublicRouteState): void {
  if (!ROUTE_READINESS.has(state.readiness)) {
    throw new RouteSelectionError("malformedDiscovery", "Invalid public route readiness.");
  }
  if (state.descriptor != null) {
    if (state.readiness !== "ready") {
      throw new RouteSelectionError(
        "malformedDiscovery",
        "Only ready public route states may expose a descriptor.",
      );
    }
    validateDescriptor(state.descriptor);
    const validPair =
      (state.provider === "native" && state.descriptor.kind === "native") ||
      (state.provider === "cloudflare" && state.descriptor.kind === "tunnel");
    if (!validPair) {
      throw new RouteSelectionError(
        "conflictingRouteMode",
        "Public route descriptor kind conflicts with configured provider.",
      );
    }
  }
}

export function validateResolveResponse(response: ResolveComputerRouteResponse, expectedComputerId: string): void {
  requireNonEmpty(response.computerId, "resolve.computerId must not be empty.");
  if (response.computerId !== expectedComputerId) {
    throw new RouteSelectionError("originOrPeerMismatch", "Resolved computerId does not match requested Computer.");
  }
  requireNonEmpty(response.authorityEpoch, "resolve.authorityEpoch must not be empty.");
  if (!Number.isInteger(response.deploymentRevision) || response.deploymentRevision <= 0) {
    throw new RouteSelectionError("malformedDiscovery", "resolve.deploymentRevision must be positive.");
  }
  validatePublicState(response.publicForwarder);
  if (response.direct != null) {
    if (response.direct.kind !== "direct") {
      throw new RouteSelectionError("conflictingRouteMode", "resolve.direct descriptor must have kind direct.");
    }
    validateDescriptor(response.direct);
  }
  if (response.resolvedAt <= 0 || response.expiresAt <= response.resolvedAt) {
    throw new RouteSelectionError("malformedDiscovery", "resolve.expiresAt must be greater than resolvedAt.");
  }
  if (response.expiresAt - response.resolvedAt > MAX_ROUTE_DESCRIPTOR_CACHE_SECS) {
    throw new RouteSelectionError("malformedDiscovery", "resolve descriptor TTL exceeds 30s bound.");
  }
}

/** Match the closed v1 read allowlist and the Host's exact session segment syntax. */
export function parsePilotRouteOperation(
  method: string,
  pathname: string,
): { operation: RouteOperation; sessionId: string } | null {
  if (method.toUpperCase() !== "GET") return null;
  const match = /^\/v1\/sessions\/([^/]+)(.*)$/.exec(pathname);
  if (!match || !SESSION_ID.test(match[1])) return null;
  const operation = SESSION_READS.get(match[2]);
  return operation ? { operation, sessionId: match[1] } : null;
}

export const QUEUE_LIST_PATH = "/v1/message-queue/list";

/** Only the restricted ingress uses a bodyless queue GET. Native keeps the original POST. */
export function restrictedSessionRead(method: string, url: URL, body?: string | FormData) {
  if (method === "POST" && url.pathname === QUEUE_LIST_PATH && !url.search) {
    let payload: unknown;
    try {
      payload = typeof body === "string" ? JSON.parse(body) : null;
    } catch {
      payload = null;
    }
    if (!payload || typeof payload !== "object" || Object.keys(payload).length !== 1 ||
        !("sessionId" in payload) || typeof payload.sessionId !== "string" || !SESSION_ID.test(payload.sessionId)) {
      throw new RouteSelectionError("operationNotAllowed", "Invalid session queue read.");
    }
    const sessionId = payload.sessionId;
    return { sessionId, operation: "sessionQueueRead" as const, path: `/v1/sessions/${sessionId}/message-queue` };
  }
  const read = parsePilotRouteOperation(method, url.pathname);
  return read ? { ...read, path: url.pathname + url.search } : null;
}
