import type { TrustedComputerRoutes } from "@talos/sdk-browser";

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

/** Keep the same opaque private key across logins, including pre-automatic devices. */
export async function routeDevice(scope: string) {
  let saved = await access(scope);
  if (saved === undefined) {
    const deviceKeys = await crypto.subtle.generateKey("Ed25519", false, ["sign", "verify"]);
    // Another tab may have committed its key while we were generating ours.
    saved = await access(scope, existing => existing === undefined ? { deviceKeys, hosts: [] } : existing);
  }
  if (!saved) throw new Error("Invalid device storage.");
  return { deviceKeys: saved.deviceKeys, hosts: saved.hosts };
}
