import type { WebContents } from "electron";
import {
  connectDesktopSocket, prepareDesktopSocket, unwrapTalosApiResponse,
  type AppProtocol, type SelectedRouteBinding,
} from "@talos/sdk-browser";
import { desktopMediaHost } from "./desktop-media";

type Grant = AppProtocol.DesktopViewGrant;
type Active = { socket: WebSocket; viewer: WebContents; token: string };
const MAX_QUEUED_BYTES = 4 * 1024 * 1024;

/** Renderer receives only a one-use local handle. The ticket and socket stay in main. */
export class RouteMedia {
  private readonly pending = new Map<string, { grant: Grant; token: string }>();
  private readonly active = new Map<string, Active>();

  async prepare(response: Response, binding: SelectedRouteBinding, token: string,
    native?: { origin: string; openSocket: (url: string) => WebSocket }, openDirectSocket?: (url: string) => WebSocket) {
    if (this.pending.size >= 8) throw new Error("Too many pending desktop streams.");
    const grant = unwrapTalosApiResponse<Grant>(await response.json());
    if (binding.kind === "direct" && !openDirectSocket) throw new Error("No verified Direct socket.");
    const handle = await prepareDesktopSocket(grant, {
      ...(native
        ? { ...native, accessToken: token, signRequestProof: binding.signNativeRequest! }
        : { origin: binding.origin!, openSocket: binding.kind === "direct" ? openDirectSocket : undefined,
          sessionToken: binding.session!.sessionToken, signRequestProof: binding.signRequestProof! }),
      assertActive: binding.assertActive, scopeSignal: binding.scopeSignal,
    });
    const streamId = "route:" + crypto.randomUUID();
    this.pending.set(streamId, { grant: handle, token });
    const expire = () => {
      this.pending.delete(streamId);
      binding.scopeSignal.removeEventListener("abort", expire);
    };
    binding.scopeSignal.addEventListener("abort", expire, { once: true });
    setTimeout(expire, 30_000).unref();
    return Response.json({ status: "success", data: { ...handle, streamId } }, { headers: { "cache-control": "no-store" } });
  }

  async invoke(method: string, params: unknown, viewer: WebContents, token?: string) {
    const { streamId, ticket, dataBase64 } = params as AppProtocol.DesktopStreamOpen & AppProtocol.DesktopStreamSend;
    if (method === "desktop/streamOpen") {
      const entry = this.pending.get(streamId);
      if (!entry || token !== entry.token || ticket !== "server:" + entry.grant.ticket) throw new Error("Invalid desktop ticket.");
      this.pending.delete(streamId);
      const socket = connectDesktopSocket(entry.grant);
      socket.binaryType = "arraybuffer";
      const stop = () => {
        this.active.delete(streamId);
        socket.close();
      };
      try {
        desktopMediaHost.own(streamId, viewer, stop);
      } catch (error) {
        socket.close();
        throw error;
      }
      this.active.set(streamId, { socket, viewer, token });
      let queued = 0;
      let writing = Promise.resolve();
      const deliver = (data: ArrayBuffer | null) => {
        const length = data?.byteLength ?? 0;
        queued += length;
        if (data && (queued > MAX_QUEUED_BYTES || length > 65536 || !length)) {
          socket.close();
          return;
        }
        writing = writing.then(async () => {
          if (this.active.get(streamId)?.socket !== socket) return;
          await desktopMediaHost.frame(crypto.randomUUID(), {
            streamId, dataBase64: data && Buffer.from(data).toString("base64"),
          });
          if (!data) this.active.delete(streamId);
        }).catch(stop).finally(() => { queued -= length; });
      };
      socket.onmessage = event => event.data instanceof ArrayBuffer ? deliver(event.data) : socket.close();
      socket.onclose = () => deliver(null);
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(() => socket.close(), 10_000);
        socket.onopen = () => { clearTimeout(timer); resolve(); };
        socket.addEventListener("close", () => { clearTimeout(timer); reject(new Error("Desktop stream closed.")); }, { once: true });
      });
      return null;
    }
    const active = this.active.get(streamId);
    if (!active || active.viewer !== viewer || token !== active.token) throw new Error("Unknown desktop stream.");
    if (method === "desktop/streamClose") {
      desktopMediaHost.release(streamId, viewer);
    } else if (method === "desktop/streamSend") {
      if (dataBase64.length > 88 * 1024) throw new Error("Desktop frame too large.");
      const bytes = Buffer.from(dataBase64, "base64");
      if (!bytes.length || bytes.length > 65536 || active.socket.bufferedAmount + bytes.length > MAX_QUEUED_BYTES ||
          active.socket.readyState !== WebSocket.OPEN) throw new Error("Desktop stream unavailable.");
      active.socket.send(bytes);
    } else throw new Error("Invalid desktop stream method.");
    return null;
  }
}
