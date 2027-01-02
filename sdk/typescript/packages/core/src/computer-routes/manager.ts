import { combineAbortSignals, createSharedWork, sleep, type SharedWork } from "./shared-work";
export { combineAbortSignals } from "./shared-work";
import { parseTalosApiErrorBody, TalosApiError, TalosHttpError } from "../adapters";
import {
  createRouteDrainingConflictError,
  DEFAULT_COLD_PROBE_BUDGET_MS,
  DEFAULT_OPERATION_DEADLINE_MS,
  DEFAULT_REACHABILITY_SUPPRESSION_MS,
  HEADER_DEVICE_KEY_ID,
  HEADER_NEGOTIATED_NATIVE_FALLBACK,
  isRouteDrainingConflictResponse,
  MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
  MAX_ROUTE_GRANT_TTL_SECS,
  MAX_ROUTE_SESSION_TTL_SECS,
  NATIVE_FALLBACK_LAN_MISS,
  parseRetryAfterMs,
  permitsPublicFallback,
  permitsReachabilitySuppression,
  RouteSelectionError,
  type AcquireRouteDemandResponse,
  type ActiveRouteSessionCredentials,
  type ClientNegotiationPolicy,
  type ComputerConnectionManagerConfig,
  type HeaderBag,
  type NegotiatedRouteMode,
  type ResolveComputerRouteResponse,
  type RouteEndpointDescriptor,
  type RouteKind,
  type RouteOperation,
  type RouteSessionChallengeResponse,
  type SelectedRouteBinding,
} from "./types";
import {
  DEFAULT_NEGOTIATION_POLICY,
  negotiateComputerRoutes,
  validateHttpsOrigin,
  validateResolveResponse,
} from "./validation";

const MAX_ROUTE_CACHE_ENTRIES = 256;

interface CachedResolve {
  targetSessionId: string;
  response: ResolveComputerRouteResponse;
  expiresAtMs: number;
}

interface CachedSession {
  routeKind: Exclude<RouteKind, "native">;
  targetSessionId: string;
  credentials: ActiveRouteSessionCredentials;
  allowedOperations: RouteOperation[];
  expiresAtMs: number;
}

interface ActiveDemand {
  readonly key: string;
  readonly authGen: number;
  readonly deviceKeyId: string;
  work: SharedWork<AcquireRouteDemandResponse>;
  waiters: number;
  demand: AcquireRouteDemandResponse | null;
  released: boolean;
  releasePromise: Promise<void> | null;
}

interface DemandLease {
  demand: AcquireRouteDemandResponse;
  release: () => Promise<void>;
}

function pruneExpired<K, V>(
  cache: Map<K, V>,
  nowMs: number,
  expiresAt: (value: V) => number,
): void {
  for (const [key, value] of cache.entries()) {
    if (expiresAt(value) <= nowMs) {
      cache.delete(key);
    }
  }
}

function setBoundedCacheEntry<K, V>(
  cache: Map<K, V>,
  key: K,
  value: V,
  nowMs: number,
  maxEntries: number,
  expiresAt: (value: V) => number,
): void {
  if (expiresAt(value) <= nowMs) {
    cache.delete(key);
    return;
  }
  pruneExpired(cache, nowMs, expiresAt);
  if (cache.size >= maxEntries && !cache.has(key)) {
    let earliestKey: K | undefined;
    let earliestExpiry = Number.POSITIVE_INFINITY;
    for (const [existingKey, existingValue] of cache.entries()) {
      const expiry = expiresAt(existingValue);
      if (expiry < earliestExpiry) {
        earliestExpiry = expiry;
        earliestKey = existingKey;
      }
    }
    if (earliestKey !== undefined) {
      cache.delete(earliestKey);
    }
  }
  cache.set(key, value);
}

function defaultNonce(): string {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `nonce_${Date.now()}_${Math.random().toString(36).slice(2)}`;
}

function keyOf(parts: ReadonlyArray<string | number | null>): string {
  return JSON.stringify(parts);
}

function classifyControlError(error: unknown, routeKind: RouteKind | null = null): RouteSelectionError {
  if (error instanceof RouteSelectionError) return error;
  if (error instanceof TalosApiError) {
    if (error.code === "unauthenticated") {
      return new RouteSelectionError("unauthenticated", "Control authentication failed.", routeKind);
    }
    if (error.code === "permissionDenied") {
      return new RouteSelectionError("accessDenied", "Route authorization was denied.", routeKind);
    }
    if (error.code === "resourceExpired" || error.code === "serviceUnavailable") {
      return new RouteSelectionError("leaseUnavailableOrExpired", "Route lease or host is unavailable.", routeKind);
    }
    if (error.code === "conflict") {
      return new RouteSelectionError("staleAuthorityEpoch", "Route authority epoch or revision changed.", routeKind);
    }
    return new RouteSelectionError("accessDenied", "Control rejected route request.", routeKind);
  }
  if (error instanceof TalosHttpError) {
    if (error.status === 401) {
      return new RouteSelectionError("unauthenticated", "Control authentication failed.", routeKind);
    }
    if (error.status === 403) {
      return new RouteSelectionError("accessDenied", "Control denied route access.", routeKind);
    }
    if (error.status >= 300 && error.status < 400) {
      return new RouteSelectionError("redirectRejected", "Control redirect rejected.", routeKind);
    }
    return new RouteSelectionError("malformedDiscovery", "Control returned an unexpected HTTP error.", routeKind);
  }
  return new RouteSelectionError("transportLostBeforeDispatch", "Control request failed.", routeKind);
}

function classifyGrantError(
  error: unknown,
  kind: Exclude<RouteKind, "native">,
): RouteSelectionError {
  if (error instanceof RouteSelectionError) {
    if (error.routeDraining && (kind !== "tunnel" || error.kind !== "leaseUnavailableOrExpired")) {
      return new RouteSelectionError(error.kind, error.message, kind);
    }
    return error;
  }
  if (kind === "tunnel" && error instanceof TalosHttpError) {
    const headers = (error as TalosHttpError & { headers?: HeaderBag }).headers;
    if (isRouteDrainingConflictResponse(error.status, headers)) {
      const apiErr = parseTalosApiErrorBody(error.body);
      if (apiErr && apiErr.code !== "serviceUnavailable") {
        return classifyControlError(new TalosApiError(apiErr), kind);
      }
      if (apiErr && apiErr.message.toLowerCase().includes("revoked")) {
        return new RouteSelectionError("accessRevoked", apiErr.message, kind);
      }
      return createRouteDrainingConflictError(parseRetryAfterMs(headers));
    }
  }
  return classifyControlError(error, kind);
}

export class ComputerConnectionManager {
  private readonly resolveCache = new Map<string, CachedResolve>();
  private readonly resolveInFlight = new Map<string, SharedWork<ResolveComputerRouteResponse>>();
  private readonly directAdmissionInFlight = new Map<string, SharedWork<ActiveRouteSessionCredentials | null>>();
  private readonly tunnelAdmissionInFlight = new Map<string, SharedWork<ActiveRouteSessionCredentials>>();
  private readonly sessionCache = new Map<string, CachedSession>();
  private readonly suppressedDirect = new Map<string, number>();
  private readonly activeDemands = new Map<string, ActiveDemand>();
  private authController = new AbortController();
  private directController = new AbortController();
  private authGeneration = 1;
  private networkGeneration = 1;

  constructor(
    readonly computerId: string,
    private readonly accountId: string,
    private readonly config: ComputerConnectionManagerConfig,
    private readonly getNegotiatedMode: (signal?: AbortSignal) => Promise<NegotiatedRouteMode>,
    private readonly onAuthInvalidated?: () => void,
  ) {}

  private invalidateScope(): void {
    if (this.onAuthInvalidated) {
      this.onAuthInvalidated();
    } else {
      this.invalidateAuth();
    }
  }

  private nowMs(): number {
    return this.config.nowMs?.() ?? Date.now();
  }

  private nowSecs(): number {
    return Math.floor(this.nowMs() / 1000);
  }

  private assertFenced(
    authGen: number,
    netGen?: number,
    signal?: AbortSignal,
    expectedDeviceKeyId?: string,
  ): void {
    const currentAccount = this.config.getAccountId()?.trim() ?? "";
    if (!currentAccount || currentAccount !== this.accountId) {
      this.invalidateScope();
      throw new RouteSelectionError("accessRevoked", "Signed-in account changed.");
    }
    if (expectedDeviceKeyId !== undefined && this.config.deviceProof.getDeviceKeyId() !== expectedDeviceKeyId) {
      this.invalidateScope();
      throw new RouteSelectionError("accessRevoked", "Device key identity changed.");
    }
    if (authGen !== this.authGeneration) {
      throw new RouteSelectionError("accessRevoked", "Route selection fenced by account or logout change.");
    }
    if (netGen !== undefined && netGen !== this.networkGeneration) {
      throw new RouteSelectionError("transportLostBeforeDispatch", "Direct route invalidated by network change.", "direct");
    }
    if (signal?.aborted) {
      throw new RouteSelectionError("accessRevoked", "Route selection cancelled.");
    }
  }

  private isAuthActive(authGen: number, expectedDeviceKeyId: string): boolean {
    const currentAccount = this.config.getAccountId()?.trim() ?? "";
    return (
      authGen === this.authGeneration &&
      currentAccount === this.accountId &&
      currentAccount.length > 0 &&
      this.config.deviceProof.getDeviceKeyId() === expectedDeviceKeyId
    );
  }

  invalidateAuth(): void {
    this.authGeneration += 1;
    this.authController.abort();
    this.authController = new AbortController();
    this.directController.abort();
    this.directController = new AbortController();
    this.resolveCache.clear();
    this.resolveInFlight.clear();
    this.directAdmissionInFlight.clear();
    this.tunnelAdmissionInFlight.clear();
    this.sessionCache.clear();
    this.suppressedDirect.clear();
    this.activeDemands.clear();
  }

  notifyNetworkChange(): void {
    this.networkGeneration += 1;
    this.directController.abort(
      new RouteSelectionError("transportLostBeforeDispatch", "Direct route invalidated by network change.", "direct"),
    );
    this.directController = new AbortController();
    this.resolveCache.clear();
    this.resolveInFlight.clear();
    this.directAdmissionInFlight.clear();
    this.suppressedDirect.clear();
    const now = this.nowMs();
    for (const [key, cached] of this.sessionCache.entries()) {
      if (cached.routeKind === "direct" || cached.expiresAtMs <= now) {
        this.sessionCache.delete(key);
      }
    }
  }

  evictSession(routeSessionId: string, targetSessionId?: string): void {
    let evicted = false;
    for (const [key, cached] of this.sessionCache.entries()) {
      if (cached.credentials.routeSessionId === routeSessionId) {
        this.sessionCache.delete(key);
        evicted = true;
      }
    }
    if (evicted && targetSessionId !== undefined) {
      for (const [key, cached] of this.resolveCache.entries()) {
        if (cached.targetSessionId === targetSessionId) {
          this.resolveCache.delete(key);
        }
      }
    }
  }

  async selectRoute(
    targetSessionId: string,
    operation: RouteOperation,
    signal?: AbortSignal,
  ): Promise<SelectedRouteBinding> {
    const authGen = this.authGeneration;
    const netGen = this.networkGeneration;
    const initialKey = this.config.deviceProof.getDeviceKeyId();
    this.assertFenced(authGen, undefined, signal, initialKey);
    const mode = await this.getNegotiatedMode(combineAbortSignals([this.authController.signal, signal]));
    const deviceKeyId = initialKey || this.config.deviceProof.getDeviceKeyId();
    this.assertFenced(authGen, netGen, signal, deviceKeyId);

    if (mode.mode === "legacyNative" || mode.mode === "standalone") {
      return {
        kind: "native",
        origin: null,
        routeId: null,
        session: null,
        scopeSignal: this.authController.signal,
        assertActive: () => this.assertFenced(authGen, undefined, undefined, deviceKeyId),
        authGeneration: authGen,
        networkGeneration: netGen,
      };
    }

    if (!deviceKeyId) {
      this.invalidateScope();
      throw new RouteSelectionError("unauthenticated", "Device identity is unavailable.");
    }

    // Avoid requesting private endpoint details without platform permission.
    const direct = mode.lanDirectVersion !== null &&
      (await this.config.platform.checkDirectEligibility(this.computerId)).eligible;
    this.assertFenced(authGen, netGen, signal, deviceKeyId);
    const resolved = await this.resolveCoalesced(
      deviceKeyId,
      targetSessionId,
      [operation],
      direct ? mode.lanDirectVersion : null,
      authGen,
      netGen,
      signal,
    );
    this.assertFenced(authGen, undefined, signal, deviceKeyId);

    // Validate deployment provider consistency BEFORE attempting Direct.
    if (resolved.publicForwarder.provider !== mode.publicForwarder) {
      throw new RouteSelectionError(
        "conflictingRouteMode",
        "Resolved public forwarder conflicts with pinned deployment.",
      );
    }

    if (
      direct &&
      resolved.direct != null &&
      resolved.direct.capabilities.includes(operation) &&
      resolved.direct.expiresAt > this.nowSecs()
    ) {
      const directResult = await this.tryDirect(
        resolved,
        resolved.direct,
        deviceKeyId,
        targetSessionId,
        operation,
        authGen,
        netGen,
        signal,
      );
      if (directResult) return directResult;
    }

    this.assertFenced(authGen, undefined, signal, deviceKeyId);
    return this.selectPublic(
      mode.publicForwarder,
      resolved,
      deviceKeyId,
      targetSessionId,
      operation,
      authGen,
      netGen,
      signal,
    );
  }

  private createDeadlineController(
    deadlineMs: number,
    parentSignal: AbortSignal,
  ): {
    signal: AbortSignal;
    timedOut: () => boolean;
    dispose: () => void;
  } {
    const controller = new AbortController();
    let expired = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onParentAbort = () => controller.abort(parentSignal.reason);
    if (parentSignal.aborted) {
      controller.abort(parentSignal.reason);
    } else {
      parentSignal.addEventListener("abort", onParentAbort, { once: true });
      const remaining = deadlineMs - this.nowMs();
      if (remaining <= 0) {
        expired = true;
        controller.abort();
      } else {
        timer = setTimeout(() => {
          expired = true;
          controller.abort();
        }, remaining);
      }
    }
    return {
      signal: controller.signal,
      timedOut: () => expired && !parentSignal.aborted,
      dispose: () => {
        if (timer !== undefined) clearTimeout(timer);
        parentSignal.removeEventListener("abort", onParentAbort);
      },
    };
  }

  private async resolveCoalesced(
    deviceKeyId: string,
    targetSessionId: string,
    operations: RouteOperation[],
    lanDirectVersion: number | null,
    authGen: number,
    netGen: number,
    callerSignal?: AbortSignal,
    bypassCache = false,
  ): Promise<ResolveComputerRouteResponse> {
    if (callerSignal?.aborted) {
      throw new RouteSelectionError("accessRevoked", "Operation aborted.");
    }
    const sortedOps = [...operations].sort();
    const key = keyOf([authGen, netGen, deviceKeyId, targetSessionId, sortedOps.join(","), lanDirectVersion]);
    if (!bypassCache) {
      const cached = this.resolveCache.get(key);
      if (cached) {
        if (cached.expiresAtMs > this.nowMs()) {
          return cached.response;
        }
        this.resolveCache.delete(key);
      }
    }
    let work = this.resolveInFlight.get(key);
    if (!work || work.isAborted()) {
      if (bypassCache) {
        this.resolveCache.delete(key);
      }
      work = createSharedWork(
        this.authController.signal,
        async (workSignal) => {
          try {
            const response = await this.config.control.resolveComputer(
              this.computerId,
              { targetSessionId, operations: sortedOps, lanDirectVersion, deviceKeyId },
              workSignal,
            );
            validateResolveResponse(response, this.computerId);
            this.assertFenced(authGen, undefined, workSignal, deviceKeyId);
            if (netGen === this.networkGeneration) {
              const now = this.nowMs();
              const ttlMs = Math.min(
                response.expiresAt * 1000,
                now + MAX_ROUTE_DESCRIPTOR_CACHE_SECS * 1000,
              );
              setBoundedCacheEntry(
                this.resolveCache,
                key,
                { targetSessionId, response, expiresAtMs: ttlMs },
                now,
                MAX_ROUTE_CACHE_ENTRIES,
                (entry) => entry.expiresAtMs,
              );
            }
            return response;
          } catch (error) {
            throw classifyControlError(error);
          }
        },
        () => {
          if (this.resolveInFlight.get(key) === work) {
            this.resolveInFlight.delete(key);
          }
        },
      );
      this.resolveInFlight.set(key, work);
    }
    return work.join(callerSignal);
  }

  private sessionKey(
    deviceKeyId: string,
    targetSessionId: string,
    operation: RouteOperation,
    kind: Exclude<RouteKind, "native">,
    descriptor: RouteEndpointDescriptor,
    resolved: ResolveComputerRouteResponse,
    netGen: number,
  ): string {
    return keyOf([
      deviceKeyId,
      targetSessionId,
      operation,
      kind,
      descriptor.routeId,
      descriptor.origin ?? "",
      descriptor.hostKeyRef ?? "",
      resolved.hostVerificationKey ?? "",
      resolved.deploymentRevision,
      descriptor.revision,
      descriptor.hostIncarnation,
      resolved.authorityEpoch,
      kind === "direct" ? netGen : 0,
    ]);
  }

  private getWarmSession(
    key: string,
    operation: RouteOperation,
  ): ActiveRouteSessionCredentials | null {
    const cached = this.sessionCache.get(key);
    if (!cached) return null;
    if (cached.expiresAtMs <= this.nowMs() || !cached.allowedOperations.includes(operation)) {
      this.sessionCache.delete(key);
      return null;
    }
    return cached.credentials;
  }

  private buildAlternateBinding(
    kind: Exclude<RouteKind, "native">,
    origin: string,
    descriptor: RouteEndpointDescriptor,
    session: ActiveRouteSessionCredentials,
    operation: RouteOperation,
    targetSessionId: string,
    authGen: number,
    netGen: number,
  ): SelectedRouteBinding {
    const scopeSignal = kind === "direct" ? this.directController.signal : this.authController.signal;
    const assertActive = () =>
      this.assertFenced(authGen, kind === "direct" ? netGen : undefined, undefined, session.deviceKeyId);
    return {
      kind,
      origin,
      routeId: descriptor.routeId,
      session,
      scopeSignal,
      assertActive,
      signRequestProof: async (exactRequestPath) => {
        assertActive();
        const proof = await this.config.deviceProof.signRequestProof({
          routeSessionId: session.routeSessionId,
          deviceKeyId: session.deviceKeyId,
          computerId: this.computerId,
          routeId: descriptor.routeId,
          routeKind: kind,
          origin,
          requestPath: exactRequestPath,
          operation,
          targetSessionId,
        });
        assertActive();
        return proof;
      },
      authGeneration: authGen,
      networkGeneration: netGen,
    };
  }

  private async tryDirect(
    resolved: ResolveComputerRouteResponse,
    descriptor: RouteEndpointDescriptor,
    deviceKeyId: string,
    targetSessionId: string,
    operation: RouteOperation,
    authGen: number,
    netGen: number,
    signal?: AbortSignal,
  ): Promise<SelectedRouteBinding | null> {
    const origin = descriptor.origin!;
    validateHttpsOrigin(origin, "direct");
    const sessKey = this.sessionKey(deviceKeyId, targetSessionId, operation, "direct", descriptor, resolved, netGen);
    const warm = this.getWarmSession(sessKey, operation);
    if (warm) {
      return this.buildAlternateBinding("direct", origin, descriptor, warm, operation, targetSessionId, authGen, netGen);
    }

    const supKey = keyOf([descriptor.routeId, descriptor.revision, descriptor.hostIncarnation, origin, netGen]);
    const suppressedUntil = this.suppressedDirect.get(supKey);
    if (suppressedUntil !== undefined) {
      if (suppressedUntil > this.nowMs()) {
        return null;
      }
      this.suppressedDirect.delete(supKey);
    }

    const admissionKey = keyOf([authGen, sessKey]);
    let work = this.directAdmissionInFlight.get(admissionKey);
    if (!work || work.isAborted()) {
      work = createSharedWork(
        this.directController.signal,
        async (workSignal): Promise<ActiveRouteSessionCredentials | null> => {
          let challenge: RouteSessionChallengeResponse;
          try {
            challenge = await this.probeChallenge(descriptor, origin, "direct", authGen, netGen, deviceKeyId, workSignal);
          } catch (error) {
            if (error instanceof RouteSelectionError && permitsPublicFallback(error.kind)) {
              if (permitsReachabilitySuppression(error.kind) && netGen === this.networkGeneration) {
                const now = this.nowMs();
                const ttl = this.config.reachabilitySuppressionMs ?? DEFAULT_REACHABILITY_SUPPRESSION_MS;
                setBoundedCacheEntry(
                  this.suppressedDirect,
                  supKey,
                  now + ttl,
                  now,
                  MAX_ROUTE_CACHE_ENTRIES,
                  (expiresAtMs) => expiresAtMs,
                );
              }
              return null;
            }
            throw error;
          }
          this.assertFenced(authGen, netGen, workSignal, deviceKeyId);
          return this.admitAlternateSession(
            resolved,
            descriptor,
            "direct",
            origin,
            challenge,
            deviceKeyId,
            targetSessionId,
            [operation],
            authGen,
            netGen,
            workSignal,
          );
        },
        () => {
          if (this.directAdmissionInFlight.get(admissionKey) === work) {
            this.directAdmissionInFlight.delete(admissionKey);
          }
        },
      );
      this.directAdmissionInFlight.set(admissionKey, work);
    }

    const session = await work.join(signal);
    if (!session) return null;
    this.assertFenced(authGen, netGen, signal, deviceKeyId);
    return this.buildAlternateBinding("direct", origin, descriptor, session, operation, targetSessionId, authGen, netGen);
  }

  private async probeChallenge(
    descriptor: RouteEndpointDescriptor,
    origin: string,
    kind: Exclude<RouteKind, "native">,
    authGen: number,
    netGen: number,
    deviceKeyId: string,
    signal: AbortSignal,
  ): Promise<RouteSessionChallengeResponse> {
    const probeAbort = new AbortController();
    let timedOut = false;
    const onParentAbort = () => probeAbort.abort();
    if (signal.aborted) probeAbort.abort();
    else signal.addEventListener("abort", onParentAbort, { once: true });
    const budgetMs = kind === "direct" ? (this.config.coldProbeBudgetMs ?? DEFAULT_COLD_PROBE_BUDGET_MS) : 3000;
    const timer = setTimeout(() => {
      timedOut = true;
      probeAbort.abort();
    }, budgetMs);

    try {
      try {
        await this.config.platform.verifyOriginTrust?.(origin, kind, this.computerId, descriptor);
      } catch (trustError) {
        if (trustError instanceof RouteSelectionError) throw trustError;
        throw new RouteSelectionError("tlsVerificationFailed", "Origin trust verification failed.", kind);
      }
      if (timedOut) {
        throw new RouteSelectionError("reachabilityTimeout", "Direct probe exceeded cold budget.", kind);
      }
      const nonce = (this.config.createNonce ?? defaultNonce)();
      const request = {
        clientNonce: nonce,
        intendedOrigin: origin,
        computerId: this.computerId,
        hostIncarnation: descriptor.hostIncarnation,
        routeId: descriptor.routeId,
        bindingRevision: descriptor.revision,
      };
      const response = await this.config.alternateTransport.sendChallenge(origin, request, probeAbort.signal);
      if (timedOut) {
        throw new RouteSelectionError("reachabilityTimeout", "Late challenge discarded after probe timeout.", kind);
      }
      this.assertFenced(authGen, kind === "direct" ? netGen : undefined, signal, deviceKeyId);
      if (
        response.clientNonce !== nonce ||
        response.computerId !== this.computerId ||
        response.hostIncarnation !== descriptor.hostIncarnation ||
        response.routeId !== descriptor.routeId ||
        response.bindingRevision !== descriptor.revision ||
        response.hostKeyRef !== descriptor.hostKeyRef ||
        response.expiresAt <= this.nowSecs()
      ) {
        throw new RouteSelectionError("hostProofInvalid", "Challenge response binding mismatch.", kind);
      }
      const verified = await this.config.platform.verifyHostProof({
        computerId: this.computerId,
        origin,
        routeKind: kind,
        descriptor,
        challengeRequest: request,
        challengeResponse: response,
      });
      if (!verified) {
        throw new RouteSelectionError("hostProofInvalid", "Host challenge proof verification failed.", kind);
      }
      if (timedOut) {
        throw new RouteSelectionError("reachabilityTimeout", "Direct probe exceeded cold budget.", kind);
      }
      return response;
    } catch (error) {
      // Never let a late probe timeout overwrite a concrete trust/security/auth failure.
      if (error instanceof RouteSelectionError && error.kind !== "ambiguousPlatformError") {
        throw error;
      }
      if (timedOut) {
        throw new RouteSelectionError("reachabilityTimeout", "Direct probe exceeded cold budget.", kind);
      }
      if (signal.aborted) {
        this.assertFenced(authGen, kind === "direct" ? netGen : undefined, signal, deviceKeyId);
      }
      if (error instanceof RouteSelectionError) throw error;
      throw new RouteSelectionError(
        "ambiguousPlatformError",
        "Alternate route challenge failed with an ambiguous platform error.",
        kind,
      );
    } finally {
      clearTimeout(timer);
      signal.removeEventListener("abort", onParentAbort);
    }
  }

  private async selectPublic(
    provider: "native" | "cloudflare",
    initialResolve: ResolveComputerRouteResponse,
    deviceKeyId: string,
    targetSessionId: string,
    operation: RouteOperation,
    authGen: number,
    netGen: number,
    signal?: AbortSignal,
  ): Promise<SelectedRouteBinding> {
    const authSignal = combineAbortSignals([this.authController.signal, signal]);
    if (provider === "native") {
      if (!this.config.deviceProof.signNativeRequest && (operation === "computerRequest" ||
          initialResolve.publicForwarder.descriptor?.capabilities.includes("computerRequest"))) {
        throw new RouteSelectionError("upgradeRequired", "A Native device signer is required.", "native");
      }
      return {
        kind: "native",
        origin: null,
        routeId: initialResolve.publicForwarder.descriptor?.routeId ?? null,
        session: null,
        signNativeRequest: this.config.deviceProof.signNativeRequest && (async binding => {
          this.assertFenced(authGen, undefined, signal, deviceKeyId);
          const proof = await this.config.deviceProof.signNativeRequest!(this.computerId, binding);
          this.assertFenced(authGen, undefined, signal, deviceKeyId);
          return proof;
        }),
        nativeHeaders: {
          [HEADER_NEGOTIATED_NATIVE_FALLBACK]: NATIVE_FALLBACK_LAN_MISS,
          [HEADER_DEVICE_KEY_ID]: deviceKeyId,
        },
        scopeSignal: this.authController.signal,
        assertActive: () => this.assertFenced(authGen, undefined, undefined, deviceKeyId),
        authGeneration: authGen,
        networkGeneration: netGen,
      };
    }

    const deadlineMs = this.nowMs() + (this.config.operationDeadlineMs ?? DEFAULT_OPERATION_DEADLINE_MS);
    let resolved = initialResolve;
    let reopenAttempted = false;

    while (true) {
      let demandLease: DemandLease | null = null;
      let attemptError: unknown = null;
      try {
        if (
          resolved.publicForwarder.readiness === "wakeable" ||
          resolved.publicForwarder.readiness === "starting" ||
          resolved.publicForwarder.readiness === "draining"
        ) {
          if (!this.config.deviceProof.signNativeRequest && (operation === "computerRequest" ||
              resolved.publicForwarder.descriptor?.capabilities.includes("computerRequest"))) {
            throw new RouteSelectionError("upgradeRequired", "Demand requires a Native device signer.", "tunnel");
          }
          const opDeadline = this.createDeadlineController(deadlineMs, authSignal);
          try {
            demandLease = await this.acquireDemandLease(
              deviceKeyId,
              targetSessionId,
              [operation],
              authGen,
              opDeadline.signal,
            );
          } catch (error) {
            if (opDeadline.timedOut()) {
              throw new RouteSelectionError(
                "reachabilityTimeout",
                "Tunnel activation did not become ready before deadline.",
                "tunnel",
              );
            }
            throw error;
          } finally {
            opDeadline.dispose();
          }
          const demand = demandLease.demand;
          const demandDeadlineMs = Math.min(demand.expiresAt * 1000, deadlineMs);
          let waitBackoffMs = Math.max(10, Math.min(demand.retryAfterMs || 25, 5_000));
          let firstPoll = true;
          while (true) {
            this.assertFenced(authGen, undefined, authSignal, deviceKeyId);
            if (resolved.publicForwarder.readiness === "ready" && resolved.publicForwarder.descriptor) break;
            if (resolved.publicForwarder.readiness === "unavailable") break;
            const remainingMs = demandDeadlineMs - this.nowMs();
            if (remainingMs <= 0) {
              throw new RouteSelectionError(
                "reachabilityTimeout",
                "Tunnel activation did not become ready before deadline.",
                "tunnel",
              );
            }
            if (!firstPoll || demand.readiness !== "ready") {
              const waitMs = Math.min(waitBackoffMs, remainingMs);
              await sleep(waitMs, authSignal);
              this.assertFenced(authGen, undefined, authSignal, deviceKeyId);
              if (this.nowMs() >= demandDeadlineMs) {
                throw new RouteSelectionError(
                  "reachabilityTimeout",
                  "Tunnel activation did not become ready before deadline.",
                  "tunnel",
                );
              }
            }
            firstPoll = false;
            const pollDeadline = this.createDeadlineController(demandDeadlineMs, authSignal);
            try {
              resolved = await this.resolveCoalesced(
                deviceKeyId,
                targetSessionId,
                [operation],
                null,
                authGen,
                netGen,
                pollDeadline.signal,
                true,
              );
            } catch (error) {
              if (pollDeadline.timedOut()) {
                throw new RouteSelectionError(
                  "reachabilityTimeout",
                  "Tunnel activation did not become ready before deadline.",
                  "tunnel",
                );
              }
              throw error;
            } finally {
              pollDeadline.dispose();
            }
            if (resolved.publicForwarder.provider !== "cloudflare") {
              throw new RouteSelectionError(
                "conflictingRouteMode",
                "Resolved public forwarder conflicts with pinned deployment.",
                "tunnel",
              );
            }
            waitBackoffMs = Math.min(waitBackoffMs * 2, 2_000);
          }
        }

        if (resolved.publicForwarder.readiness !== "ready" || !resolved.publicForwarder.descriptor) {
          throw new RouteSelectionError("leaseUnavailableOrExpired", "Configured Tunnel route is not ready.", "tunnel");
        }

        const descriptor = resolved.publicForwarder.descriptor;
        if (!descriptor.capabilities.includes(operation)) {
          throw new RouteSelectionError("operationNotAllowed", "Operation not permitted on Tunnel descriptor.", "tunnel");
        }
        const origin = descriptor.origin!;
        validateHttpsOrigin(origin, "tunnel");
        const sessKey = this.sessionKey(deviceKeyId, targetSessionId, operation, "tunnel", descriptor, resolved, netGen);
        const warm = this.getWarmSession(sessKey, operation);
        if (warm) {
          return this.buildAlternateBinding("tunnel", origin, descriptor, warm, operation, targetSessionId, authGen, netGen);
        }

        const tunnelAdmissionKey = keyOf([authGen, sessKey]);
        let tunnelWork = this.tunnelAdmissionInFlight.get(tunnelAdmissionKey);
        if (!tunnelWork || tunnelWork.isAborted()) {
          tunnelWork = createSharedWork(
            this.authController.signal,
            async (workSignal) => {
              const challenge = await this.probeChallenge(descriptor, origin, "tunnel", authGen, netGen, deviceKeyId, workSignal);
              this.assertFenced(authGen, undefined, workSignal, deviceKeyId);
              return this.admitAlternateSession(
                resolved,
                descriptor,
                "tunnel",
                origin,
                challenge,
                deviceKeyId,
                targetSessionId,
                [operation],
                authGen,
                netGen,
                workSignal,
              );
            },
            () => {
              if (this.tunnelAdmissionInFlight.get(tunnelAdmissionKey) === tunnelWork) {
                this.tunnelAdmissionInFlight.delete(tunnelAdmissionKey);
              }
            },
          );
          this.tunnelAdmissionInFlight.set(tunnelAdmissionKey, tunnelWork);
        }
        const session = await tunnelWork.join(signal);
        this.assertFenced(authGen, undefined, signal, deviceKeyId);
        return this.buildAlternateBinding("tunnel", origin, descriptor, session, operation, targetSessionId, authGen, netGen);
      } catch (error) {
        attemptError = error;
      } finally {
        if (demandLease) {
          await demandLease.release();
        }
      }

      if (
        attemptError instanceof RouteSelectionError &&
        attemptError.routeDraining &&
        attemptError.kind === "leaseUnavailableOrExpired" &&
        !reopenAttempted
      ) {
        reopenAttempted = true;
        this.assertFenced(authGen, undefined, authSignal, deviceKeyId);
        for (const [key, cached] of this.resolveCache.entries()) {
          if (cached.targetSessionId === targetSessionId) this.resolveCache.delete(key);
        }
        for (const [key, cached] of this.sessionCache.entries()) {
          if (cached.routeKind === "tunnel" && cached.targetSessionId === targetSessionId) {
            this.sessionCache.delete(key);
          }
        }
        const remainingMs = deadlineMs - this.nowMs();
        if (remainingMs <= 0) {
          throw new RouteSelectionError("reachabilityTimeout", "Tunnel reopen exceeded original operation deadline.", "tunnel");
        }
        if (attemptError.retryAfterMs && attemptError.retryAfterMs > 0) {
          await sleep(Math.min(attemptError.retryAfterMs, 2000, remainingMs), authSignal);
          this.assertFenced(authGen, undefined, authSignal, deviceKeyId);
        }
        const reopenDeadline = this.createDeadlineController(deadlineMs, authSignal);
        try {
          resolved = await this.resolveCoalesced(
            deviceKeyId,
            targetSessionId,
            [operation],
            null,
            authGen,
            netGen,
            reopenDeadline.signal,
            true,
          );
        } catch (error) {
          if (reopenDeadline.timedOut()) {
            throw new RouteSelectionError("reachabilityTimeout", "Tunnel reopen exceeded original operation deadline.", "tunnel");
          }
          throw error;
        } finally {
          reopenDeadline.dispose();
        }
        this.assertFenced(authGen, undefined, authSignal, deviceKeyId);
        if (resolved.publicForwarder.provider !== "cloudflare") {
          throw new RouteSelectionError(
            "conflictingRouteMode",
            "Resolved public forwarder conflicts with pinned deployment.",
            "tunnel",
          );
        }
        continue;
      }
      throw attemptError;
    }
  }

  private async releaseDemandEntry(entry: ActiveDemand): Promise<void> {
    if (entry.released) {
      await entry.releasePromise;
      return;
    }
    if (!entry.demand) return;
    entry.released = true;
    const demandId = entry.demand.demandId;
    // Only release while original auth/account/device scope is still active;
    // after logout or account switch, rely on bounded server TTL.
    if (!this.isAuthActive(entry.authGen, entry.deviceKeyId)) return;
    entry.releasePromise = this.config.control
      .releaseDemand(this.computerId, demandId, entry.deviceKeyId, this.authController.signal)
      .then(() => undefined)
      .catch(() => undefined);
    await entry.releasePromise;
  }

  private async acquireDemandLease(
    deviceKeyId: string,
    targetSessionId: string,
    operations: RouteOperation[],
    authGen: number,
    callerSignal?: AbortSignal,
  ): Promise<DemandLease> {
    if (callerSignal?.aborted) {
      throw new RouteSelectionError("accessRevoked", "Operation aborted.");
    }
    const sortedOps = [...operations].sort();
    const key = keyOf([authGen, deviceKeyId, targetSessionId, sortedOps.join(",")]);
    const now = this.nowMs();
    let entry = this.activeDemands.get(key);
    if (
      !entry ||
      entry.released ||
      entry.waiters <= 0 ||
      entry.work.isAborted() ||
      (entry.demand !== null && entry.demand.expiresAt * 1000 <= now)
    ) {
      const nextEntry: ActiveDemand = {
        key,
        authGen,
        deviceKeyId,
        work: undefined as unknown as SharedWork<AcquireRouteDemandResponse>,
        waiters: 0,
        demand: null,
        released: false,
        releasePromise: null,
      };
      nextEntry.work = createSharedWork(
        this.authController.signal,
        async (workSignal) => {
          try {
            const response = await this.config.control.acquireDemand(
              this.computerId,
              {
                clientRequestId: (this.config.createNonce ?? defaultNonce)(),
                deviceKeyId,
                targetSessionId,
                operations: sortedOps,
              },
              workSignal,
            );
            if (!response.demandId.trim() || response.computerId !== this.computerId) {
              throw new RouteSelectionError("malformedDiscovery", "Control returned malformed route demand response.", "tunnel");
            }
            nextEntry.demand = response;
            if (nextEntry.waiters <= 0) {
              if (this.activeDemands.get(key) === nextEntry) {
                this.activeDemands.delete(key);
              }
              await this.releaseDemandEntry(nextEntry);
              throw new RouteSelectionError("accessRevoked", "Operation aborted.");
            }
            this.assertFenced(authGen, undefined, workSignal, deviceKeyId);
            return response;
          } catch (error) {
            if (this.activeDemands.get(key) === nextEntry && nextEntry.demand === null) {
              this.activeDemands.delete(key);
            }
            throw classifyControlError(error, "tunnel");
          }
        },
        () => {
          if (this.activeDemands.get(key) === nextEntry && (nextEntry.waiters <= 0 || nextEntry.demand === null)) {
            this.activeDemands.delete(key);
          }
        },
      );
      this.activeDemands.set(key, nextEntry);
      entry = nextEntry;
    }

    // Acquire waiter reference before dispatching or awaiting the shared promise.
    entry.waiters += 1;
    const ownedEntry = entry;
    let releasedByCaller = false;
    const release = async (): Promise<void> => {
      if (releasedByCaller) return;
      releasedByCaller = true;
      ownedEntry.waiters -= 1;
      if (ownedEntry.waiters <= 0) {
        if (this.activeDemands.get(key) === ownedEntry) {
          this.activeDemands.delete(key);
        }
        await this.releaseDemandEntry(ownedEntry);
      }
    };

    try {
      const demand = ownedEntry.demand ?? (await ownedEntry.work.join(callerSignal));
      if (callerSignal?.aborted) {
        throw new RouteSelectionError("accessRevoked", "Operation aborted.");
      }
      return { demand, release };
    } catch (error) {
      await release();
      throw error;
    }
  }

  private async admitAlternateSession(
    resolved: ResolveComputerRouteResponse,
    descriptor: RouteEndpointDescriptor,
    kind: Exclude<RouteKind, "native">,
    origin: string,
    challenge: RouteSessionChallengeResponse,
    deviceKeyId: string,
    targetSessionId: string,
    operations: RouteOperation[],
    authGen: number,
    netGen: number,
    signal: AbortSignal,
  ): Promise<ActiveRouteSessionCredentials> {
    let grant;
    try {
      grant = await this.config.control.issueGrant(
        this.computerId,
        {
          routeId: descriptor.routeId,
          kind,
          origin,
          hostIncarnation: descriptor.hostIncarnation,
          authorityEpoch: resolved.authorityEpoch,
          bindingRevision: descriptor.revision,
          deploymentRevision: resolved.deploymentRevision,
          deviceKeyId,
          targetSessionId,
          operations,
        },
        signal,
      );
    } catch (error) {
      throw classifyGrantError(error, kind);
    }

    const nowSec = this.nowSecs();
    if (
      !grant.grantToken.trim() ||
      !grant.grantId.trim() ||
      grant.authorityEpoch !== resolved.authorityEpoch ||
      grant.routeId !== descriptor.routeId ||
      grant.routeKind !== kind ||
      grant.issuedAt <= 0 ||
      grant.expiresAt <= nowSec ||
      grant.expiresAt <= grant.issuedAt ||
      grant.expiresAt - grant.issuedAt > MAX_ROUTE_GRANT_TTL_SECS
    ) {
      throw new RouteSelectionError("grantInvalidOrConsumed", "Control returned invalid or mismatched route grant.", kind);
    }

    this.assertFenced(authGen, kind === "direct" ? netGen : undefined, signal, deviceKeyId);
    const deviceProof = await this.config.deviceProof.signDeviceProof({
      computerId: this.computerId,
      origin,
      routeKind: kind,
      challengeId: challenge.challengeId,
      clientNonce: challenge.clientNonce,
      hostIncarnation: descriptor.hostIncarnation,
      routeId: descriptor.routeId,
      bindingRevision: descriptor.revision,
      deviceKeyId,
      grantId: grant.grantId,
      grantToken: grant.grantToken,
      targetSessionId,
      operations,
    });
    this.assertFenced(authGen, kind === "direct" ? netGen : undefined, signal, deviceKeyId);

    const created = await this.config.alternateTransport.createSession(
      origin,
      {
        challengeId: challenge.challengeId,
        grantToken: grant.grantToken,
        deviceKeyId,
        deviceProof,
      },
      signal,
    );
    const postCreateNow = this.nowSecs();
    if (
      !created.routeSessionId.trim() ||
      !created.sessionToken.trim() ||
      !created.decisionId.trim() ||
      created.routeId !== descriptor.routeId ||
      created.routeKind !== kind ||
      created.expiresAt <= postCreateNow ||
      created.expiresAt - postCreateNow > MAX_ROUTE_SESSION_TTL_SECS ||
      !operations.every((op) => created.allowedOperations.includes(op))
    ) {
      throw new RouteSelectionError("grantInvalidOrConsumed", "Host returned invalid, expired, or under-scoped route session.", kind);
    }
    this.assertFenced(authGen, kind === "direct" ? netGen : undefined, signal, deviceKeyId);

    const credentials: ActiveRouteSessionCredentials = {
      routeSessionId: created.routeSessionId,
      sessionToken: created.sessionToken,
      deviceKeyId,
    };
    // A broader Host response never authorizes reuse outside the requested grant.
    const cacheNowMs = this.nowMs();
    for (const op of operations) {
      const sessKey = this.sessionKey(deviceKeyId, targetSessionId, op, kind, descriptor, resolved, netGen);
      setBoundedCacheEntry(
        this.sessionCache,
        sessKey,
        {
          routeKind: kind,
          targetSessionId,
          credentials,
          allowedOperations: operations,
          expiresAtMs: created.expiresAt * 1000,
        },
        cacheNowMs,
        MAX_ROUTE_CACHE_ENTRIES,
        (entry) => entry.expiresAtMs,
      );
    }
    return credentials;
  }
}

export class ComputerConnectionRegistry {
  private readonly managers = new Map<string, ComputerConnectionManager>();
  private readonly policy: ClientNegotiationPolicy;
  private negotiationScope = new AbortController();
  private authGeneration = 1;
  private advertised = false;
  private activeAccountId: string | null = null;
  private activeDeviceKeyId: string | null = null;
  private pinnedMode: NegotiatedRouteMode | null = null;
  private negotiationInFlight: SharedWork<NegotiatedRouteMode> | null = null;

  constructor(readonly config: ComputerConnectionManagerConfig) {
    this.policy = { ...DEFAULT_NEGOTIATION_POLICY, ...config.policy };
  }

  async ensureNegotiated(signal?: AbortSignal): Promise<NegotiatedRouteMode> {
    if (signal?.aborted) throw new RouteSelectionError("accessRevoked", "Operation aborted.");
    const authGen = this.authGeneration;
    const startAccount = this.config.getAccountId()?.trim() ?? "";
    const startDeviceKeyId = this.config.deviceProof.getDeviceKeyId();
    if (
      (this.activeAccountId !== null && startAccount !== this.activeAccountId) ||
      (this.activeDeviceKeyId !== null && startDeviceKeyId !== this.activeDeviceKeyId)
    ) {
      this.invalidateAuth();
      throw new RouteSelectionError("accessRevoked", "Route negotiation fenced by auth change.");
    }
    if (this.pinnedMode) return this.pinnedMode;
    let work = this.negotiationInFlight;
    if (!work || work.isAborted()) {
      const workAuthGen = this.authGeneration;
      const workAccount = startAccount;
      const workDeviceKeyId = startDeviceKeyId;
      work = createSharedWork(
        this.negotiationScope.signal,
        async (workSignal) => {
          const assertNegotiationActive = () => {
            if (workSignal.aborted || workAuthGen !== this.authGeneration) {
              throw new RouteSelectionError("accessRevoked", "Route negotiation fenced by auth or network change.");
            }
            const currentAccount = this.config.getAccountId()?.trim() ?? "";
            if (workAccount && currentAccount !== workAccount) {
              this.invalidateAuth();
              throw new RouteSelectionError("accessRevoked", "Signed-in account changed during route negotiation.");
            }
            const currentKey = this.config.deviceProof.getDeviceKeyId();
            if (workDeviceKeyId && currentKey !== workDeviceKeyId) {
              this.invalidateAuth();
              throw new RouteSelectionError("accessRevoked", "Device key identity changed during route negotiation.");
            }
          };
          try {
            const caps = await this.config.control.readCapabilities(workSignal);
            assertNegotiationActive();
            if (caps.computerRoutes != null) this.advertised = true;
            else if (this.advertised) throw new RouteSelectionError("upgradeRequired", "Computer route advertisement disappeared.");
            const negotiated = negotiateComputerRoutes(caps.relay, caps.computerRoutes, this.policy);
            await this.config.prepareMode?.(negotiated, workSignal);
            assertNegotiationActive();
            const loadedAccount = this.config.getAccountId()?.trim() ?? "";
            const loadedKey = this.config.deviceProof.getDeviceKeyId();
            if (this.activeAccountId === null && loadedAccount) {
              this.activeAccountId = loadedAccount;
            }
            if (loadedKey) {
              this.activeDeviceKeyId = loadedKey;
            }
            this.pinnedMode = negotiated;
            return negotiated;
          } catch (error) {
            if (error instanceof RouteSelectionError) throw error;
            throw new RouteSelectionError("malformedDiscovery", "Capability discovery failed.");
          }
        },
        () => {
          if (this.negotiationInFlight === work) {
            this.negotiationInFlight = null;
          }
        },
      );
      this.negotiationInFlight = work;
    }
    const mode = await work.join(signal);
    if (authGen !== this.authGeneration) {
      throw new RouteSelectionError("accessRevoked", "Route negotiation fenced by auth change.");
    }
    return mode;
  }

  forComputer(computerId: string): ComputerConnectionManager {
    const accountId = this.config.getAccountId()?.trim() ?? "";
    if (!accountId) {
      this.invalidateAuth();
      throw new RouteSelectionError("unauthenticated", "A signed-in account is required for Computer routes.");
    }
    const deviceKeyId = this.config.deviceProof.getDeviceKeyId();
    if (
      (this.activeAccountId !== null && this.activeAccountId !== accountId) ||
      (this.activeDeviceKeyId !== null && this.activeDeviceKeyId !== deviceKeyId)
    ) {
      this.invalidateAuth();
    }
    this.activeAccountId = accountId;
    this.activeDeviceKeyId = deviceKeyId || null;
    const key = keyOf([this.config.issuer, accountId, computerId]);
    let manager = this.managers.get(key);
    if (!manager) {
      manager = new ComputerConnectionManager(
        computerId,
        accountId,
        this.config,
        (sig) => this.ensureNegotiated(sig),
        () => this.invalidateAuth(),
      );
      this.managers.set(key, manager);
    }
    return manager;
  }

  invalidateAuth(): void {
    this.authGeneration += 1;
    this.negotiationScope.abort();
    this.negotiationScope = new AbortController();
    this.negotiationInFlight = null;
    this.pinnedMode = null;
    this.activeAccountId = null;
    this.activeDeviceKeyId = null;
    for (const manager of this.managers.values()) {
      manager.invalidateAuth();
    }
    this.managers.clear();
    this.config.onInvalidateAuth?.();
  }

  notifyNetworkChange(): void {
    this.negotiationScope.abort();
    this.negotiationScope = new AbortController();
    this.negotiationInFlight = null;
    this.pinnedMode = null;
    for (const manager of this.managers.values()) {
      manager.notifyNetworkChange();
    }
  }
}
