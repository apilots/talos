import type { WebContents } from "electron";
import {
  connectDesktopSocket, prepareDesktopSocket, unwrapTalosApiResponse,
  type AppProtocol, type SelectedRouteBinding,
} from "@talos/sdk-browser";
import { desktopMediaHost } from "./desktop-media";

type Grant = AppProtocol.DesktopViewGrant;
export interface RouteMediaAccount {
  userId: string;
  signal?: AbortSignal;
  getToken: () => string | null | undefined;
  getUserId: () => string | null | undefined;
}
type Pending = { grant: Grant; account: RouteMediaAccount; cleanup: () => void };
type Active = { socket: WebSocket; viewer: WebContents; account: RouteMediaAccount };
const MAX_QUEUED_BYTES = 4 * 1024 * 1024;

/** Renderer receives only a one-use local handle. The ticket and socket stay in main. */
export class RouteMedia {
  private readonly pending = new Map<string, Pending>();
  private readonly active = new Map<string, Active>();

  private matchesAccount(account: RouteMediaAccount, presentedToken?: string): boolean {
    if (account.signal?.aborted) return false;
    const currentUser = account.getUserId()?.trim() ?? "";
    if (currentUser !== account.userId) return false;
    const currentToken = account.getToken()?.trim() ?? "";
    const presented = presentedToken?.trim() ?? "";
    return Boolean(currentToken && presented && presented === currentToken);
  }

  async prepare(
    response: Response,
    binding: SelectedRouteBinding,
    token: string,
    native?: { origin: string; openSocket: (url: string) => WebSocket },
    openDirectSocket?: (url: string) => WebSocket,
    account: RouteMediaAccount = { userId: "", getToken: () => token, getUserId: () => "" },
  ) {
    if (account.signal?.aborted) throw new Error("The desktop account changed.");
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
    if (account.signal?.aborted) throw new Error("The desktop account changed.");
    const streamId = "route:" + crypto.randomUUID();
    const cleanup = () => {
      clearTimeout(timer);
      binding.scopeSignal.removeEventListener("abort", expire);
      account.signal?.removeEventListener("abort", expire);
    };
    const expire = () => {
      this.pending.delete(streamId);
      cleanup();
    };
    const timer = setTimeout(expire, 30_000);
    timer.unref();
    binding.scopeSignal.addEventListener("abort", expire, { once: true });
    account.signal?.addEventListener("abort", expire, { once: true });
    this.pending.set(streamId, { grant: handle, account, cleanup });
    return Response.json({ status: "success", data: { ...handle, streamId } }, { headers: { "cache-control": "no-store" } });
  }

  async invoke(method: string, params: unknown, viewer: WebContents, token?: string) {
    const { streamId, ticket, dataBase64 } = params as AppProtocol.DesktopStreamOpen & AppProtocol.DesktopStreamSend;
    if (method === "desktop/streamOpen") {
      const entry = this.pending.get(streamId);
      if (!entry || !this.matchesAccount(entry.account, token) || ticket !== "server:" + entry.grant.ticket) {
        throw new Error("Invalid desktop ticket.");
      }
      this.pending.delete(streamId);
      entry.cleanup();
      const socket = connectDesktopSocket(entry.grant);
      socket.binaryType = "arraybuffer";
      const onAccountAbort = () => desktopMediaHost.release(streamId, viewer);
      const stop = () => {
        entry.account.signal?.removeEventListener("abort", onAccountAbort);
        this.active.delete(streamId);
        socket.close();
      };
      try {
        desktopMediaHost.own(streamId, viewer, stop);
      } catch (error) {
        socket.close();
        throw error;
      }
      this.active.set(streamId, { socket, viewer, account: entry.account });
      entry.account.signal?.addEventListener("abort", onAccountAbort, { once: true });
      if (entry.account.signal?.aborted) {
        onAccountAbort();
        throw new Error("The desktop account changed.");
      }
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
          if (!data) {
            entry.account.signal?.removeEventListener("abort", onAccountAbort);
            this.active.delete(streamId);
          }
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
    if (!active || active.viewer !== viewer || !this.matchesAccount(active.account, token)) throw new Error("Unknown desktop stream.");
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
