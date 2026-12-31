import type { RouteMedia } from "./route-media";
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import { app, dialog, safeStorage, powerMonitor } from "electron";
import { DesktopLan, directPins } from "./direct-lan";
import { RouteSelectionError, createWebCryptoComputerRoutes, deferredWebCryptoRoutes, type AppProtocol, type TrustedComputerRoutes } from "@talos/sdk-browser";
import type { DesktopAppServerController } from "./app-server-controller";
import { isInsecureLinuxStorageBackend, writePrivateAtomic } from "./browser-import/store";
import { createDesktopCloudRouteFetch } from "./desktop-computer-routes";
import { trustedServerUrl } from "./server-fetch";

interface SavedDevice {
  scope: string;
  privateKey: string;
  publicKey: string;
  hosts: TrustedComputerRoutes["hosts"];
}

async function loadDevice(scope: string) {
  if (!safeStorage.isEncryptionAvailable() || isInsecureLinuxStorageBackend(safeStorage, process.platform)) {
    throw new Error("Computer routes require secure system key storage.");
  }
  const id = createHash("sha256").update(scope).digest("hex");
  const file = path.join(app.getPath("userData"), "route-devices", id);
  const write = (value: SavedDevice) => writePrivateAtomic(file, safeStorage.encryptString(JSON.stringify(value)));
  let saved: SavedDevice;
  try {
    saved = JSON.parse(safeStorage.decryptString(await readFile(file))) as SavedDevice;
    if (scope !== saved.scope) throw new Error("Device belongs to a different account.");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    const keys = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
    saved = {
      scope, hosts: [],
      privateKey: Buffer.from(await crypto.subtle.exportKey("pkcs8", keys.privateKey)).toString("base64url"),
      publicKey: Buffer.from(await crypto.subtle.exportKey("raw", keys.publicKey)).toString("base64url"),
    };
    await write(saved);
  }
  const raw = Buffer.from(saved.publicKey, "base64url");
  const approvedDeviceKeyId = "ed25519:" + createHash("sha256").update(raw).digest().subarray(0, 16).toString("base64url");
  const deviceKeys = {
    privateKey: await crypto.subtle.importKey("pkcs8", Buffer.from(saved.privateKey, "base64url"), "Ed25519", false, ["sign"]),
    publicKey: await crypto.subtle.importKey("raw", raw, "Ed25519", true, ["verify"]),
  };
  const options = { deviceKeys, approvedDeviceKeyId, hosts: saved.hosts };
  return {
    options, publicKey: saved.publicKey,
    async importHosts(signal: AbortSignal) {
      // Pin input comes exclusively from a user-selected file, never from IPC payloads.
      const selection = await dialog.showOpenDialog({ properties: ["openFile"], filters: [{ name: "JSON", extensions: ["json"] }] });
      if (selection.canceled) return false;
      const file = selection.filePaths[0];
      const info = await stat(file);
      if (!info.isFile() || info.size > 65536) throw new Error("Invalid host file.");
      const hosts = JSON.parse(await readFile(file, "utf8")) as TrustedComputerRoutes["hosts"];
      await createWebCryptoComputerRoutes({ ...options, hosts });
      directPins(hosts);
      signal.throwIfAborted();
      await write({ ...saved, hosts });
      return true;
    },
  };
}

export function desktopRouteDevice(runtime: DesktopAppServerController, control: typeof fetch, media: RouteMedia) {
  let current: { signal: AbortSignal; ready: ReturnType<typeof create> } | undefined;

  async function create(account: NonNullable<DesktopAppServerController["routeAccount"]>) {
    const identity = await runtime.invoke<AppProtocol.DesktopComputerIdentityResponse>("desktop/computerIdentity", null);
    const issuer = trustedServerUrl(identity.connectionsEndpoint ?? "").origin;
    const scope = JSON.stringify([issuer, account.userId]);
    let pending: ReturnType<typeof loadDevice> | undefined;
    const device = () => pending ??= loadDevice(scope).catch(error => { pending = undefined; throw error; });
    let disposed = false;
    const lan = new DesktopLan(() => send.notifyNetworkChange());
    const computerRoutes = deferredWebCryptoRoutes(scope, async () => {
      const { options } = await device();
      account.signal.throwIfAborted();
      if (disposed) throw new RouteSelectionError("accessRevoked", "Device registration changed.");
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
          async verifyOriginTrust(origin, kind, id) {
            if (kind === "direct" && !lan.permitted(id)) {
              throw new RouteSelectionError("platformVerificationUnavailable", "Direct access has not been enabled.", kind);
            }
            await computerRoutes.platform.verifyOriginTrust!(origin, kind, id);
          },
        },
      },
      media, alternateTransportFetch: lan.fetch, openDirectSocket: lan.openSocket,
    });
    const networkChanged = () => { lan.invalidate(); send.notifyNetworkChange(); };
    const dispose = () => {
      disposed = true;
      account.signal.removeEventListener("abort", dispose);
      powerMonitor.removeListener("resume", networkChanged);
      powerMonitor.removeListener("suspend", networkChanged);
      lan.dispose();
      send.invalidateAuth();
    };
    powerMonitor.on("resume", networkChanged);
    powerMonitor.on("suspend", networkChanged);
    account.signal.addEventListener("abort", dispose, { once: true });
    return { send, device, account, dispose, networkChanged };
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
    if (!request.headers.has("x-talos-computer")) return control(request);
    const routes = await active();
    routes.account.signal.throwIfAborted();
    return routes.send(request);
  };

  return {
    send,
    notifyNetworkChange() {
      void current?.ready.then(routes => routes.networkChanged(), () => undefined);
    },
    async registration(importHosts: boolean) {
      const routes = await active();
      const { account } = routes;
      const device = await routes.device();
      account.signal.throwIfAborted();
      if (importHosts) {
        if (!await device.importHosts(account.signal)) return null;
        account.signal.throwIfAborted();
        routes.dispose();
        current = undefined;
      }
      return JSON.stringify({ ownerUserId: account.userId, deviceKeyId: device.options.approvedDeviceKeyId, publicKey: device.publicKey });
    },
  };
}
