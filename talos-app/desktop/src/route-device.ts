import type { RouteMedia } from "./route-media";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { app, safeStorage, powerMonitor } from "electron";
import { DesktopLan } from "./direct-lan";
import { deferredWebCryptoRoutes, type AppProtocol, type TrustedComputerRoutes } from "@talos/sdk-browser";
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

export function desktopRouteDevice(runtime: DesktopAppServerController, control: typeof fetch, media: RouteMedia) {
  let current: { signal: AbortSignal; ready: ReturnType<typeof create> } | undefined;

  async function create(account: NonNullable<DesktopAppServerController["routeAccount"]>) {
    const identity = await runtime.invoke<AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null);
    const issuer = trustedServerUrl(identity.connectionsEndpoint ?? "").origin;
    const scope = JSON.stringify([issuer, account.userId]);
    const lan = new DesktopLan(() => send.notifyNetworkChange());
    const computerRoutes = deferredWebCryptoRoutes(scope, async () => {
      const options = await deviceFor(scope, issuer, account.userId);
      account.signal.throwIfAborted();
      lan.configure(options.hosts);
      return options;
    });
    account.signal.throwIfAborted();
    const send = createDesktopCloudRouteFetch(runtime, control, {
      getUserId: () => account.signal.aborted ? undefined : account.userId,
      getToken: () => account.signal.aborted ? undefined : account.token,
      computerRoutes: {
        ...computerRoutes, issuer, policy: { supportedLanDirectVersions: [1] },
        platform: {
          ...computerRoutes.platform,
          checkDirectEligibility: id => Promise.resolve(id && lan.permitted(id)
            ? { eligible: true as const }
            : { eligible: false as const, reason: "platformVerificationUnavailable" as const }),
          async verifyOriginTrust(origin, kind, id, descriptor) {
            await computerRoutes.platform.verifyOriginTrust!(origin, kind, id, descriptor);
            account.signal.throwIfAborted();
            if (kind === "direct") lan.approve(id, origin);
          },
        },
      },
      media, alternateTransportFetch: lan.fetch, openDirectSocket: lan.openSocket,
    });
    const networkChanged = () => { lan.invalidate(); send.notifyNetworkChange(); };
    const dispose = () => {
      account.signal.removeEventListener("abort", dispose);
      powerMonitor.removeListener("resume", networkChanged);
      powerMonitor.removeListener("suspend", networkChanged);
      lan.dispose();
      send.invalidateAuth();
    };
    powerMonitor.on("resume", networkChanged);
    powerMonitor.on("suspend", networkChanged);
    account.signal.addEventListener("abort", dispose, { once: true });
    return { send, account, networkChanged, deviceId: () => computerRoutes.deviceProof.getDeviceKeyId() };
  }

  function active() {
    const account = runtime.routeAccount;
    if (!account) throw new Error("A verified desktop account is required.");
    if (current?.signal !== account.signal) {
      const ready = create(account).catch(error => {
        if (current?.ready === ready) current = undefined;
        throw error;
      });
      current = { signal: account.signal, ready };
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
      const key = decodeURIComponent(match[1]);
      const response = await control(request);
      // The renderer does not own the route manager. Fence local streams
      // before reporting self-revocation, preserving other devices' sessions.
      const active = current;
      if (response.ok && active) {
        const routes = await active.ready.catch(() => undefined);
        if (routes && current === active && routes.deviceId() === key) {
          runtime.invalidateRouteAccount();
          current = undefined;
        }
      }
      return response;
    }
    const routes = await active();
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
