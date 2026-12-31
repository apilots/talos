import { RouteSelectionError, type DesktopViewGrant } from "@talos/sdk-core";
import { computerRequestBinding } from "./signed-request";

type SocketRoute = {
  origin: string;
  openSocket?: (url: string) => WebSocket;
  signRequestProof: (binding: string) => Promise<string>;
  assertActive: () => void;
  scopeSignal: AbortSignal;
} & ({ sessionToken: string } | { accessToken: string });

const pending = new WeakMap<DesktopViewGrant, () => WebSocket>();

/** Keep the route session and ticket in the trusted transport, never in a URL or serialized grant. */
export async function prepareDesktopSocket(grant: DesktopViewGrant, route: SocketRoute) {
  const { ticket, streamId } = grant;
  if (!ticket || !streamId) throw new RouteSelectionError("accessDenied", "Invalid desktop ticket.");
  const path = "/v1/desktop/stream?streamId=" + encodeURIComponent(streamId);
  const binding = await computerRequestBinding("GET", path, new TextEncoder().encode(ticket), new Headers());
  const deviceProof = await route.signRequestProof(binding);
  route.assertActive();
  const handle = { ...grant, ticket: "route:" + crypto.randomUUID() };
  pending.set(handle, () => {
    route.assertActive();
    const url = route.origin.replace(/^http/, "ws") + path;
    const socket = route.openSocket ? route.openSocket(url) : new WebSocket(url);
    const close = () => socket.close();
    route.scopeSignal.addEventListener("abort", close, { once: true });
    socket.addEventListener("close", () => route.scopeSignal.removeEventListener("abort", close), { once: true });
    socket.addEventListener("open", () => {
      try {
        route.assertActive();
        const credentials = "accessToken" in route ? { accessToken: route.accessToken } : { routeSession: route.sessionToken };
        socket.send(JSON.stringify({ ticket, ...credentials, deviceProof }));
      } catch {
        socket.close();
      }
    }, { once: true });
    return socket;
  });
  return handle;
}

export function connectDesktopSocket(grant: DesktopViewGrant) {
  const connect = pending.get(grant);
  if (!connect) throw new RouteSelectionError("accessRevoked", "Desktop grant is unavailable.");
  pending.delete(grant);
  return connect();
}
