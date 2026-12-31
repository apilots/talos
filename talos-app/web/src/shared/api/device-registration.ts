import { getConnectionSettings } from "@/shared/store/app-store";
import { connectionScope } from "@/shared/store/connection-scope";
import { configureWebComputerRoutes } from "./client";
import { getDesktopBridge } from "./desktop-client";
import { registration, saveRouteHosts } from "./route-device";
import { resolveServerBaseUrl } from "./server-base-url";

interface Registration {
  scope: string;
  editor: "file" | "text";
  load(): Promise<{ approval: string; hosts: string }>;
  save(hosts: string): Promise<boolean>;
}

/** Keep the account identity, secret storage and trusted pin source on the same side of IPC. */
export function deviceRegistration(connection: ReturnType<typeof getConnectionSettings>): Registration | undefined {
  if (connection.authStatus !== "authenticated") return;
  const scope = connectionScope(connection);
  const desktop = getDesktopBridge();
  if (desktop) {
    const device = desktop.routeDevice;
    if (!device) return;
    return {
      scope, editor: "file",
      load: async () => ({ approval: await device(false) ?? "", hosts: "" }),
      save: async () => Boolean(await device(true)),
    };
  }
  if (new URL(resolveServerBaseUrl()).protocol !== "https:") return;
  return {
    scope, editor: "text",
    async load() {
      const value = await registration(scope, connection.userId);
      return { approval: JSON.stringify(value.approval), hosts: JSON.stringify(value.hosts, null, 2) };
    },
    async save(hosts) {
      const device = await saveRouteHosts(scope, hosts);
      if (scope !== connectionScope(getConnectionSettings())) return false;
      await configureWebComputerRoutes(device);
      return true;
    },
  };
}
