import type { RouteMedia } from "./route-media";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { app, safeStorage, powerMonitor } from "electron";
import { DesktopLan } from "./direct-lan";
import {
  combineAbortSignals,
  deferredWebCryptoRoutes,
  RouteSelectionError,
  type AppProtocol,
  type TrustedComputerRoutes,
} from "@talos/sdk-browser";
import type { DesktopAppServerController } from "./app-server-controller";
import { isInsecureLinuxStorageBackend, writePrivateAtomic } from "./browser-import/store";
import { createDesktopCloudRouteFetch } from "./desktop-computer-routes";
import { unixRouteDevice } from "./unix-route-device";
import { trustedServerUrl } from "./server-fetch";

interface SavedDevice {
  scope: string;
  privateKey: string;
  publicKey: string;
  hosts: TrustedComputerRoutes["hosts"];
}

async function loadDevice(scope: string, issuer: string, userId: string) {
  const id = createHash("sha256").update(scope).digest("hex");
  const file = path.join(app.getPath("userData"), "route-devices", id);
  const encrypted = await readFile(file).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "ENOENT") throw error;
    return undefined;
  });
  if ((encrypted || process.platform === "win32") &&
      (!safeStorage.isEncryptionAvailable() || isInsecureLinuxStorageBackend(safeStorage, process.platform))) {
    throw new Error("Computer routes require secure system key storage.");
  }
  let saved: SavedDevice | undefined;
  if (encrypted) {
    saved = JSON.parse(safeStorage.decryptString(encrypted)) as SavedDevice;
    if (scope !== saved.scope) throw new Error("Device belongs to a different account.");
  }
  if (process.platform !== "win32") {
    const previous = saved && Buffer.from(saved.privateKey, "base64url");
    return { deviceKeys: await unixRouteDevice(issuer, userId, previous), hosts: saved ? saved.hosts : [] };
  }
  if (!saved) {
    const keys = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
    saved = {
      scope, hosts: [],
      privateKey: Buffer.from(await crypto.subtle.exportKey("pkcs8", keys.privateKey)).toString("base64url"),
      publicKey: Buffer.from(await crypto.subtle.exportKey("raw", keys.publicKey)).toString("base64url"),
    };
    await writePrivateAtomic(file, safeStorage.encryptString(JSON.stringify(saved)));
  }
  const raw = Buffer.from(saved.publicKey, "base64url");
  const deviceKeys = {
    privateKey: await crypto.subtle.importKey("pkcs8", Buffer.from(saved.privateKey, "base64url"), "Ed25519", false, ["sign"]),
    publicKey: await crypto.subtle.importKey("raw", raw, "Ed25519", true, ["verify"]),
  };
  return { deviceKeys, hosts: saved.hosts };
}

// A login refresh can overlap first use. Only one key may be installed per scope.
const pending = new Map<string, ReturnType<typeof loadDevice>>();

function deviceFor(scope: string, issuer: string, userId: string) {
  let loading = pending.get(scope);
  if (!loading) {
    loading = loadDevice(scope, issuer, userId).finally(() => pending.delete(scope));
    pending.set(scope, loading);
  }
  return loading;
}

function abortError(reason: unknown): Error {
  return reason instanceof Error ? reason : new DOMException("The desktop account changed.", "AbortError");
}

function awaitAccount<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(abortError(signal.reason));
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(abortError(signal.reason));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      value => { signal.removeEventListener("abort", onAbort); resolve(value); },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error instanceof Error ? error : new Error(String(error)));
      },
    );
  });
}

export function desktopRouteDevice(runtime: DesktopAppServerController, control: typeof fetch, media: RouteMedia) {
  let current: { signal: AbortSignal; ready: ReturnType<typeof create> } | undefined;

  async function create(account: NonNullable<DesktopAppServerController["routeAccount"]>) {
    account.signal.throwIfAborted();
    const identity = await runtime.invoke<AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null);
    account.signal.throwIfAborted();
    const issuer = trustedServerUrl(identity.connectionsEndpoint ?? "").origin;
    const scope = JSON.stringify([issuer, account.userId]);
    const lan = new DesktopLan(() => { if (!account.signal.aborted) send.notifyNetworkChange(); });
    const assertAccount = () => {
      if (account.signal.aborted) {
        throw new RouteSelectionError("accessRevoked", "The desktop account changed.");
      }
    };
    const computerRoutes = deferredWebCryptoRoutes(scope, async () => {
      assertAccount();
      const options = await deviceFor(scope, issuer, account.userId);
      assertAccount();
      lan.configure(options.hosts);
      return options;
    });
    const send = createDesktopCloudRouteFetch(runtime, control, {
      accountSignal: account.signal,
      getUserId: () => account.signal.aborted ? undefined : account.userId,
      getToken: () => account.signal.aborted ? undefined : account.token,
      computerRoutes: {
        ...computerRoutes, issuer, policy: { supportedLanDirectVersions: [1] },
        async prepareMode(mode, signal) {
          assertAccount();
          await computerRoutes.prepareMode?.(mode, combineAbortSignals([account.signal, signal]));
          assertAccount();
        },
        deviceProof: {
          getDeviceKeyId: () => account.signal.aborted ? "" : computerRoutes.deviceProof.getDeviceKeyId(),
          signNativeRequest: (id, binding) => {
            assertAccount();
            return computerRoutes.deviceProof.signNativeRequest!(id, binding);
          },
          signDeviceProof: input => {
            assertAccount();
            return computerRoutes.deviceProof.signDeviceProof(input);
          },
          signRequestProof: input => {
            assertAccount();
            return computerRoutes.deviceProof.signRequestProof(input);
          },
        },
        platform: {
          ...computerRoutes.platform,
          checkDirectEligibility: id => Promise.resolve(!account.signal.aborted && id && lan.permitted(id)
            ? { eligible: true as const }
            : { eligible: false as const, reason: "platformVerificationUnavailable" as const }),
          async verifyOriginTrust(origin, kind, id, descriptor) {
            assertAccount();
            await computerRoutes.platform.verifyOriginTrust!(origin, kind, id, descriptor);
            assertAccount();
            if (kind === "direct") lan.approve(id, origin);
          },
          verifyHostProof: input => {
            assertAccount();
            return computerRoutes.platform.verifyHostProof(input);
          },
        },
      },
      media, alternateTransportFetch: lan.fetch, openDirectSocket: lan.openSocket,
    });
    const networkChanged = () => {
      if (account.signal.aborted) return;
      lan.invalidate();
      send.notifyNetworkChange();
    };
    const tokenRefreshed = (refreshed: NonNullable<DesktopAppServerController["routeAccount"]>) => {
      if (refreshed.signal !== account.signal || account.signal.aborted) return;
      lan.invalidate();
      send.invalidateAuth();
    };
    const stopTokenRefresh = runtime.onRouteTokenRefreshed(tokenRefreshed);
    const dispose = () => {
      if (current?.signal === account.signal) current = undefined;
      stopTokenRefresh();
      account.signal.removeEventListener("abort", dispose);
      powerMonitor.removeListener("resume", networkChanged);
      powerMonitor.removeListener("suspend", networkChanged);
      lan.dispose();
      send.invalidateAuth();
      send.notifyNetworkChange();
    };
    powerMonitor.on("resume", networkChanged);
    powerMonitor.on("suspend", networkChanged);
    account.signal.addEventListener("abort", dispose, { once: true });
    if (account.signal.aborted) {
      dispose();
      account.signal.throwIfAborted();
    }
    return {
      send, account, networkChanged,
      deviceId: () => account.signal.aborted ? "" : computerRoutes.deviceProof.getDeviceKeyId(),
    };
  }

  function active() {
    const account = runtime.routeAccount;
    if (!account || account.signal.aborted) throw new Error("A verified desktop account is required.");
    if (current?.signal !== account.signal) {
      const ready = create(account).catch(error => {
        if (current?.ready === ready) current = undefined;
        throw error;
      });
      const entry = { signal: account.signal, ready };
      current = entry;
      account.signal.addEventListener("abort", () => {
        if (current === entry) current = undefined;
      }, { once: true });
    }
    return current.ready;
  }

  const send: typeof fetch = async (input, init) => {
    const request = new Request(input, init);
    if (request.method === "POST" && new URL(request.url).pathname === "/v1/auth/logout") {
      // Revoke the signer and pending account lookups even if the network is down.
      runtime.invalidateRouteAccount();
      current = undefined;
      return control(request);
    }
    if (!request.headers.has("x-talos-computer")) {
      const match = request.method === "DELETE" && /^\/v1\/connections\/devices\/([^/]+)$/.exec(new URL(request.url).pathname);
      if (!match) return control(request);
      let key: string;
      try {
        key = decodeURIComponent(match[1]);
      } catch {
        return control(request);
      }
      const response = await control(request);
      // The renderer does not own the route manager. Fence local streams
      // before reporting self-revocation, preserving other devices' sessions.
      if (response.ok) {
        const active = current;
        const routes = active ? await active.ready.catch(() => undefined) : undefined;
        const loadedKey = routes && current === active ? routes.deviceId() : "";
        if (!loadedKey || loadedKey === key) {
          runtime.invalidateRouteAccount();
          current = undefined;
        }
      }
      return response;
    }
    const account = runtime.routeAccount;
    if (!account || account.signal.aborted) throw new Error("A verified desktop account is required.");
    const routes = await awaitAccount(active(), account.signal);
    routes.account.signal.throwIfAborted();
    return routes.send(request);
  };

  return {
    send,
    notifyNetworkChange() {
      void current?.ready.then(routes => routes.networkChanged(), () => undefined);
    },
  };
}
