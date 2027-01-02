import { RouteSelectionError, validateHttpsOrigin, type DeviceProofProvider, type HostProofVerificationInput, type RouteEndpointDescriptor } from "@talos/sdk-core";
import { resolvedHostKey, type BrowserComputerRoutesOptions } from "./computer-routes";

type TrustedHost = { computerId: string; verificationKey: string } & (
  | { origin: string; tunnelZone?: never; certificatePem?: string }
  | { tunnelZone: string; origin?: never; certificatePem?: never }
);

export interface TrustedComputerRoutes {
  /** Only for statically provisioned SDK clients. Omit for automatic account access. */
  approvedDeviceKeyId?: string;
  deviceKeys: CryptoKeyPair;
  /** Provisioned by the trusted account authority, independently of route discovery. */
  hosts: readonly TrustedHost[];
}

function validatePin(pin: TrustedHost) {
  if (typeof pin?.computerId !== "string" || !pin.computerId.trim() || typeof pin.verificationKey !== "string") {
    throw new RouteSelectionError("originOrPeerMismatch", "Expected a trusted Host identity.");
  }
  decode(pin.verificationKey, 32);
  if (pin.origin !== undefined && pin.tunnelZone === undefined) {
    if (pin.certificatePem !== undefined) {
      validateHttpsOrigin(pin.origin, "direct");
      if (!/^\d+(?:\.\d+){3}$/.test(new URL(pin.origin).hostname) || typeof pin.certificatePem !== "string" || !pin.certificatePem.trim()) {
        throw new RouteSelectionError("originOrPeerMismatch", "Direct requires an IP and a pinned certificate.");
      }
    } else validateHttpsOrigin(pin.origin, "tunnel");
  } else if (pin.origin === undefined && pin.certificatePem === undefined && typeof pin.tunnelZone === "string" &&
      pin.tunnelZone.length <= 217 && !pin.tunnelZone.includes(":")) {
    validateHttpsOrigin("https://" + pin.tunnelZone, "tunnel");
  } else {
    throw new RouteSelectionError("originOrPeerMismatch", "Expected one trusted Tunnel origin or zone.");
  }
  return { ...pin };
}

function matchesPin(pin: TrustedHost, computerId: string, origin: string) {
  if (pin.computerId !== computerId) return false;
  if (pin.origin !== undefined) return pin.origin === origin;
  // Cloudflare provisioning assigns a fresh allocation label under the configured zone.
  const prefix = /^https:\/\/tl-[0-9a-f]{32}\./.exec(origin);
  return prefix !== null && origin.slice(prefix[0].length) === pin.tunnelZone;
}

const encoder = new TextEncoder();

function base64url(bytes: Uint8Array) {
  return btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

function decode(value: string, length: number) {
  if (value.length !== Math.ceil(length * 4 / 3) || !/^[a-zA-Z0-9_-]+$/.test(value)) throw new Error("Invalid proof encoding.");
  const bytes = Uint8Array.from(atob(value.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
  if (bytes.length !== length || base64url(bytes) !== value) throw new Error("Non-canonical proof encoding.");
  return bytes;
}

async function sha256(bytes: Uint8Array<ArrayBuffer>) {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
}

async function keyId(bytes: Uint8Array<ArrayBuffer>) {
  return "ed25519:" + base64url((await sha256(bytes)).subarray(0, 16));
}

// Mirror route_host/proof.rs. Each text field is UTF-8 with a big-endian u32 length.
function transcript(domain: string, ...fields: (string | number | readonly string[])[]) {
  const chunks = [encoder.encode("talos.route." + domain + ".v1\0")];
  function count(value: number) {
    const bytes = new Uint8Array(4);
    new DataView(bytes.buffer).setUint32(0, value);
    chunks.push(bytes);
  }
  function text(value: string) {
    const bytes = encoder.encode(value);
    count(bytes.length);
    chunks.push(bytes);
  }
  if (domain !== "host-challenge") count(1);
  for (const field of fields) {
    if (typeof field === "string") text(field);
    else if (typeof field === "number") {
      if (!Number.isSafeInteger(field) || field < 0) throw new Error("Invalid proof integer.");
      const bytes = new Uint8Array(8);
      new DataView(bytes.buffer).setBigUint64(0, BigInt(field));
      chunks.push(bytes);
    } else {
      count(field.length);
      field.forEach(text);
    }
  }
  const result = new Uint8Array(chunks.reduce((n, c) => n + c.length, 0));
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.length;
  }
  return result;
}

function freshness() {
  const issuedAt = Math.floor(Date.now() / 1000);
  return { issuedAt, expiresAt: issuedAt + 30, nonce: crypto.randomUUID() };
}

function createDeviceProof(privateKey: CryptoKey, id: string, publicKey: string): DeviceProofProvider {
  async function sign<T extends { deviceKeyId: string }>(payload: T, bytes: Uint8Array<ArrayBuffer>) {
    if (payload.deviceKeyId !== id) throw new RouteSelectionError("accessRevoked", "Device key changed.");
    const signature = base64url(new Uint8Array(await crypto.subtle.sign("Ed25519", privateKey, bytes)));
    const encoded = encoder.encode(JSON.stringify({ version: 1, ...payload, signature }));
    if (encoded.length > 3072) throw new RouteSelectionError("operationNotAllowed", "Device proof exceeds the Host size limit.");
    return base64url(encoded);
  }
  return {
    getDeviceKeyId: () => id,
    async signNativeRequest(computerId, binding) {
      const { issuedAt, nonce } = freshness();
      const message = ["talos-native-v2", computerId, id, issuedAt, nonce, binding].join("\n");
      const bytes = await crypto.subtle.sign("Ed25519", privateKey, encoder.encode(message));
      return ["v2", publicKey, issuedAt, nonce, base64url(new Uint8Array(bytes))].join(".");
    },
    async signDeviceProof(input) {
      const { challengeId, clientNonce, computerId, hostIncarnation, routeId, routeKind, origin,
        bindingRevision, deviceKeyId, grantToken, targetSessionId, operations } = input;
      const requestedOperations = [...operations];
      const grantSha256 = base64url(await sha256(encoder.encode(grantToken)));
      const time = freshness();
      return sign({ challengeId, clientNonce, computerId, hostIncarnation, routeId, routeKind, origin,
        bindingRevision, deviceKeyId, grantSha256, targetSessionId, requestedOperations, ...time },
      transcript("device-session-create", challengeId, clientNonce, computerId, hostIncarnation, routeId,
        routeKind, origin, bindingRevision, deviceKeyId, grantSha256, targetSessionId, requestedOperations,
        time.issuedAt, time.expiresAt, time.nonce));
    },
    async signRequestProof(input) {
      const { routeSessionId, deviceKeyId, computerId, routeId, routeKind, origin,
        requestPath, operation, targetSessionId } = input;
      const time = freshness();
      return sign({ routeSessionId, deviceKeyId, computerId, routeId, routeKind, origin,
        requestPath, operation, targetSessionId, ...time },
      transcript("device-request", routeSessionId, deviceKeyId, computerId, routeId, routeKind, origin,
        requestPath, operation, targetSessionId, time.issuedAt, time.expiresAt, time.nonce));
    },
  };
}

/** Browser and Electron main adapter for a provisioned account. No key storage or peer discovery. */
export async function createWebCryptoComputerRoutes(
  { deviceKeys: { privateKey, publicKey }, approvedDeviceKeyId, hosts }: TrustedComputerRoutes,
): Promise<BrowserComputerRoutesOptions> {
  const pins = hosts.map(validatePin);
  const raw = new Uint8Array(await crypto.subtle.exportKey("raw", publicKey));
  if (privateKey.extractable || privateKey.algorithm.name !== "Ed25519" || publicKey.algorithm.name !== "Ed25519" ||
      (approvedDeviceKeyId !== undefined && await keyId(raw) !== approvedDeviceKeyId)) {
    throw new RouteSelectionError("unauthenticated", "A non-exportable Ed25519 device key is required.");
  }
  const probe = crypto.getRandomValues(new Uint8Array(32));
  const signature = await crypto.subtle.sign("Ed25519", privateKey, probe);
  if (!await crypto.subtle.verify("Ed25519", publicKey, signature, probe)) {
    throw new RouteSelectionError("unauthenticated", "Mismatched device key pair.");
  }
  async function trustedKey(computerId: string, origin: string, kind: "direct" | "tunnel", descriptor: RouteEndpointDescriptor) {
    if (descriptor.kind !== kind || descriptor.origin !== origin) return;
    const fixed = pins.filter(pin => pin.computerId === computerId);
    if (approvedDeviceKeyId !== undefined || fixed.length) {
      for (const pin of fixed) {
        if ((kind === "direct") !== (pin.certificatePem !== undefined) || !matchesPin(pin, computerId, origin)) continue;
        const bytes = decode(pin.verificationKey, 32);
        if (await keyId(bytes) === descriptor.hostKeyRef) return bytes;
      }
      return;
    }
    const resolved = resolvedHostKey(descriptor, computerId, origin);
    if (!resolved) return;
    const bytes = decode(resolved, 32);
    if (await keyId(bytes) === descriptor.hostKeyRef) return bytes;
  }
  async function verifyHostProof({
    computerId, origin, routeKind, descriptor, challengeRequest: q, challengeResponse: r,
  }: HostProofVerificationInput) {
    if (descriptor.kind !== routeKind ||
        descriptor.origin !== origin || q.intendedOrigin !== origin ||
        q.computerId !== computerId || r.computerId !== computerId || q.clientNonce !== r.clientNonce ||
        q.bindingRevision !== descriptor.revision || r.bindingRevision !== descriptor.revision ||
        q.routeId !== descriptor.routeId || r.routeId !== descriptor.routeId ||
        q.hostIncarnation !== descriptor.hostIncarnation || r.hostIncarnation !== descriptor.hostIncarnation ||
        r.expiresAt <= Math.floor(Date.now() / 1000)) return false;
    try {
      const bytes = await trustedKey(computerId, origin, routeKind, descriptor);
      if (!bytes || r.hostKeyRef !== descriptor.hostKeyRef) return false;
      const host = await crypto.subtle.importKey("raw", bytes, "Ed25519", false, ["verify"]);
      return crypto.subtle.verify("Ed25519", host, decode(r.hostProof, 64),
        transcript("host-challenge", r.challengeId, r.clientNonce, origin, computerId, r.hostIncarnation,
          r.routeId, routeKind, r.bindingRevision, r.hostKeyRef, r.expiresAt));
    } catch {
      return false;
    }
  }
  return {
    policy: { supportedLanDirectVersions: [] },
    deviceProof: createDeviceProof(privateKey, approvedDeviceKeyId ?? "ed25519-pub:" + base64url(raw), base64url(raw)),
    platform: {
      // WebCrypto does not establish an interface-bound LAN peer.
      checkDirectEligibility: () => Promise.resolve({ eligible: false, reason: "platformVerificationUnavailable" }),
      async verifyOriginTrust(origin, kind, computerId, descriptor) {
        if (!await trustedKey(computerId, origin, kind, descriptor)) {
          throw new RouteSelectionError("originOrPeerMismatch", "No trusted Host for this Computer and origin.", kind);
        }
      },
      verifyHostProof,
    },
  };
}

// Remember support across client recreation (e.g. a login refresh)
// without storing access tokens or device credentials in the discovery cache.
const advertised = new Set<string>();

export function deferredWebCryptoRoutes(
  scope: string, load: () => Promise<TrustedComputerRoutes>,
): BrowserComputerRoutesOptions {
  let ready: BrowserComputerRoutesOptions | undefined;
  let loading: Promise<BrowserComputerRoutesOptions> | undefined;
  let generation = 0;
  function current() {
    if (!ready) throw new RouteSelectionError("unauthenticated", "Device is unavailable.");
    return ready;
  }
  return {
    policy: { supportedLanDirectVersions: [] },
    onInvalidateAuth() {
      generation += 1;
      ready = undefined;
      loading = undefined;
    },
    async prepareMode(mode, signal) {
      if (signal?.aborted) throw new RouteSelectionError("accessRevoked", "Operation aborted.");
      if (mode.mode !== "routeAware") {
        if (advertised.has(scope)) throw new RouteSelectionError("upgradeRequired", "Computer routes are required for this account.");
        return;
      }
      advertised.add(scope);
      if (ready) return;
      const gen = generation;
      const pending = (loading ??= load().then(createWebCryptoComputerRoutes));
      let loaded: BrowserComputerRoutesOptions;
      try {
        loaded = await new Promise<BrowserComputerRoutesOptions>((resolve, reject) => {
          const onAbort = () => reject(new RouteSelectionError("accessRevoked", "Operation aborted."));
          if (signal?.aborted) {
            onAbort();
            return;
          }
          signal?.addEventListener("abort", onAbort, { once: true });
          pending.then(
            (value) => {
              signal?.removeEventListener("abort", onAbort);
              resolve(value);
            },
            (error) => {
              signal?.removeEventListener("abort", onAbort);
              reject(
                error instanceof Error
                  ? error
                  : new RouteSelectionError("platformVerificationUnavailable", "Secure device storage is unavailable."),
              );
            },
          );
        });
      } catch (error) {
        if (loading === pending) loading = undefined;
        if (error instanceof RouteSelectionError) throw error;
        throw new RouteSelectionError("platformVerificationUnavailable", "Secure device storage is unavailable.");
      }
      if (signal?.aborted || gen !== generation) {
        if (loading === pending) loading = undefined;
        throw new RouteSelectionError("accessRevoked", "Operation aborted.");
      }
      ready = loaded;
    },
    deviceProof: {
      getDeviceKeyId: () => ready?.deviceProof.getDeviceKeyId() ?? "",
      signNativeRequest: (id, binding) => current().deviceProof.signNativeRequest!(id, binding),
      signDeviceProof: input => current().deviceProof.signDeviceProof(input),
      signRequestProof: input => current().deviceProof.signRequestProof(input),
    },
    platform: {
      checkDirectEligibility: () => current().platform.checkDirectEligibility(),
      verifyOriginTrust: (...args) => current().platform.verifyOriginTrust!(...args),
      verifyHostProof: input => current().platform.verifyHostProof(input),
    },
  };
}
