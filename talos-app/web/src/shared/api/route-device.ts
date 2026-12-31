import { createWebCryptoComputerRoutes, type TrustedComputerRoutes } from "@talos/sdk-browser";

function base64(bytes: Uint8Array) {
  return btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

function openStore() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const open = indexedDB.open("talos-route-devices", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("devices");
    open.onerror = () => reject(open.error ?? new Error("Could not open device storage."));
    open.onsuccess = () => resolve(open.result);
  });
}

async function access(scope: string, update?: (value?: TrustedComputerRoutes) => TrustedComputerRoutes) {
  const db = await openStore();
  try {
    return await new Promise<TrustedComputerRoutes | undefined>((resolve, reject) => {
      const tx = db.transaction("devices", update ? "readwrite" : "readonly");
      const store = tx.objectStore("devices");
      const read = store.get(scope);
      let value: TrustedComputerRoutes | undefined;
      read.onsuccess = () => {
        value = read.result as TrustedComputerRoutes | undefined;
        if (update) {
          value = update(value);
          store.put(value, scope);
        }
      };
      tx.oncomplete = () => resolve(value);
      tx.onabort = () => reject(tx.error ?? new Error("Device storage operation aborted."));
    });
  } finally {
    db.close();
  }
}

/** The operator approves only the exported public identity. IndexedDB keeps the private CryptoKey opaque. */
export async function routeDevice(scope: string) {
  const current = await access(scope);
  if (current) return current;
  const deviceKeys = await crypto.subtle.generateKey("Ed25519", false, ["sign", "verify"]);
  const raw = await crypto.subtle.exportKey("raw", deviceKeys.publicKey);
  const digest = await crypto.subtle.digest("SHA-256", raw);
  const approvedDeviceKeyId = "ed25519:" + base64(new Uint8Array(digest, 0, 16));
  // A concurrent tab may already have installed a key while we were generating one.
  return (await access(scope, existing => existing ?? { deviceKeys, approvedDeviceKeyId, hosts: [] }))!;
}

export async function registration(scope: string, ownerUserId: string) {
  const device = await routeDevice(scope);
  const publicKey = base64(new Uint8Array(await crypto.subtle.exportKey("raw", device.deviceKeys.publicKey)));
  return { approval: { ownerUserId, deviceKeyId: device.approvedDeviceKeyId, publicKey }, hosts: device.hosts };
}

export async function saveRouteHosts(scope: string, input: string) {
  const hosts = JSON.parse(input) as TrustedComputerRoutes["hosts"];
  const updated = { ...await routeDevice(scope), hosts };
  await createWebCryptoComputerRoutes(updated);
  return (await access(scope, () => updated))!;
}
