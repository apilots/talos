import { connectDesktopSocket, prepareDesktopSocket } from "./desktop-route";
export { prepareDesktopSocket, connectDesktopSocket } from "./desktop-route";
import { readProductResponse } from "./response";
import { reportBufferedUpload, signedRequest } from "./signed-request";
export { signedRequest, computerRequestBinding } from "./signed-request";
import {
  EventStreamContentType,
  fetchEventSource,
} from "@microsoft/fetch-event-source";
import {
  AppProtocol,
  RouteSelectionError,
  TalosClient,
  TalosApiError,
  type HttpAdapter,
  type DesktopStreamAdapter,
  type DesktopViewGrant,
  type HttpRequestOptions,
  parseTalosApiErrorBody,
  parseTalosJson,
  TalosHttpError,
  type StreamAdapter,
  type StreamRequestOptions,
  unwrapTalosApiResponse,
} from "@talos/sdk-core";
import {
  createBrowserComputerConnectionRegistry,
  type BrowserComputerRoutesOptions,
} from "./computer-routes";

export * from "@talos/sdk-core";
export type { BrowserComputerRoutesOptions } from "./computer-routes";

export interface BrowserClientOptions {
  baseUrl: string;
  getToken?: () => string | null | undefined;
  /** Signed-in actor to verify when a restarted Server requires admission. */
  getUserId?: () => string | null | undefined;
  /** Use the same host transport for JSON, multipart uploads and event streams. */
  fetch?: typeof globalThis.fetch;
  /** Opt-in feat-075 ComputerConnectionManager routing for scoped Computer clients. */
  computerRoutes?: BrowserComputerRoutesOptions;
}

type HttpResponse = Pick<Response, "ok" | "status" | "statusText" | "text">;

async function readJson<T>(response: HttpResponse, url: string, method: string): Promise<T> {
  const body = await response.text();
  if (!response.ok) {
    throw httpFailure({ method, status: response.status, statusText: response.statusText, body, url });
  }
  return unwrapTalosApiResponse<T>(parseTalosJson(body));
}

/** Bind one operation, including visibility reconnects, to its original credentials. */
class BrowserServerSession {
  readonly token: string | null | undefined;
  private readonly userId: string | null | undefined;
  private readonly userUrl: string;
  private readonly fetchServer: typeof globalThis.fetch;

  constructor(private readonly options: BrowserClientOptions) {
    this.token = options.getToken?.();
    this.userId = options.getUserId?.();
    this.userUrl = options.baseUrl.replace(/\/$/, "") + "/v1/user";
    this.fetchServer = options.fetch ?? globalThis.fetch.bind(globalThis);
  }

  async fetch(url: string, init: RequestInit, onUploadProgress?: HttpRequestOptions["onUploadProgress"],
    sign?: HttpRequestOptions["signNativeRequest"]) {
    if (sign) {
      this.assertSameActor();
      const signed = await signedRequest(url, init, sign, onUploadProgress);
      this.assertSameActor();
      const response = await this.fetchServer(url, { ...signed, redirect: "error", credentials: "omit" });
      this.assertSameActor();
      if (response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400)) {
        throw new RouteSelectionError("redirectRejected", "HTTP redirect is forbidden.");
      }
      reportBufferedUpload(signed.body, onUploadProgress);
      return response;
    }
    const send = () => this.fetchServer(url, {
      ...(init.body instanceof FormData && onUploadProgress ? uploadRequest(url, init, onUploadProgress) : init),
      redirect: "error",
    });
    this.assertSameActor();
    const response = await send();
    if (response.status !== 401 || !this.token || !this.userId || url === this.userUrl) return response;

    if ((init.method ?? "GET") !== "GET") return response;
    await response.text();
    this.assertSameActor();
    const bootstrap = await this.fetchServer(this.userUrl, {
      method: "GET", headers: { Authorization: `Bearer ${this.token}` }, signal: init.signal, redirect: "error",
    });
    const identity = await readJson<AppProtocol.UserCurrentResponse>(bootstrap, this.userUrl, "GET");
    this.assertSameActor(identity?.user?.user_id === this.userId);
    return send();
  }

  assertSameActor(matches = true) {
    if (!matches || this.options.getToken?.() !== this.token || this.options.getUserId?.() !== this.userId) {
      throw new TalosApiError({ code: AppProtocol.ErrorCode.PermissionDenied, message: "The signed-in account has changed.", localization: null });
    }
  }
}

class BrowserHttpAdapter implements HttpAdapter {
  constructor(private readonly options: BrowserClientOptions) {}

  async request<T>(url: string, options?: HttpRequestOptions): Promise<T> {
    const session = new BrowserServerSession(options?.anonymous
      ? { baseUrl: this.options.baseUrl, fetch: this.options.fetch }
      : this.options);
    const isMultipart = options?.body instanceof FormData;
    const method = options?.method ?? "GET";
    if (isMultipart && options?.onUploadProgress && !this.options.fetch && !options.signNativeRequest && typeof XMLHttpRequest === "function") {
      return readJson<T>(await xhrRequest(url, options, session.token), url, method);
    }
    const response = await session.fetch(url, {
      method, signal: options?.signal,
      ...(options?.cache ? { cache: options.cache } : {}),
      ...(options?.anonymous ? { credentials: "omit" } : {}),
      headers: {
        ...(options?.anonymous ? { Accept: "application/json" } : {}),
        ...(!isMultipart && !(options?.anonymous && method === "GET") ? { "Content-Type": "application/json" } : {}),
        ...(session.token ? { Authorization: `Bearer ${session.token}` } : {}),
        ...(options?.headers ?? {}),
      },
      body: options?.body,
    }, options?.onUploadProgress, options?.signNativeRequest);
    if (options?.signNativeRequest && method === "POST" && new URL(url).pathname === "/v1/desktop/open") {
      const grant = await readJson<DesktopViewGrant>(response, url, method);
      const signal = options.signal ?? new AbortController().signal;
      if (!session.token) throw new Error("Missing desktop credentials.");
      return await prepareDesktopSocket(grant, {
        origin: this.options.baseUrl.replace(/\/$/, ""), accessToken: session.token,
        signRequestProof: options.signNativeRequest, scopeSignal: signal,
        assertActive: () => { signal.throwIfAborted(); session.assertSameActor(); },
      }) as T;
    }
    return readProductResponse(response, options, () => readJson<T>(response, url, method));
  }
}

/** Count encoded multipart bytes as the selected transport consumes them, without buffering the upload. */
function uploadRequest(url: string, init: RequestInit, onProgress: NonNullable<HttpRequestOptions["onUploadProgress"]>) {
  const request = new Request(url, init);
  const reader = request.body!.getReader();
  let loadedBytes = 0;
  const body = new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { value, done } = await reader.read();
        if (done) {
          controller.close();
          onProgress({ loadedBytes, totalBytes: loadedBytes });
        } else {
          loadedBytes += value.byteLength;
          controller.enqueue(value);
          onProgress({ loadedBytes, totalBytes: null });
        }
      } catch (error) {
        controller.error(error);
      }
    },
    cancel: reason => reader.cancel(reason),
  }, { highWaterMark: 0 });
  return { ...init, headers: request.headers, body, duplex: "half" as const };
}

function xhrRequest(
  url: string,
  options: HttpRequestOptions,
  token: string | null | undefined,
): Promise<HttpResponse> {
  return new Promise((resolve, reject) => {
    const method = options.method ?? "GET";
    const xhr = new XMLHttpRequest();
    const signal = options.signal;
    const abort = () => xhr.abort();
    const finish = (result: () => void) => {
      signal?.removeEventListener("abort", abort);
      result();
    };

    xhr.open(method, url);
    if (token) {
      xhr.setRequestHeader("Authorization", `Bearer ${token}`);
    }
    for (const [name, value] of Object.entries(options.headers ?? {})) {
      xhr.setRequestHeader(name, value);
    }
    xhr.upload.onprogress = (event) => {
      options.onUploadProgress?.({
        loadedBytes: event.loaded,
        totalBytes: event.lengthComputable ? event.total : null,
      });
    };
    xhr.onload = () => {
      finish(() => resolve({
        ok: xhr.status >= 200 && xhr.status < 300,
        status: xhr.status,
        statusText: xhr.statusText,
        text: () => Promise.resolve(xhr.responseText),
      }));
    };
    xhr.onerror = () => finish(() => reject(new TypeError("Network request failed.")));
    xhr.onabort = () =>
      finish(() => reject(new DOMException("The operation was aborted.", "AbortError")));
    if (signal?.aborted) {
      finish(() => reject(abortError(signal)));
      return;
    }
    signal?.addEventListener("abort", abort, { once: true });
    xhr.send(options.body ?? null);
  });
}

function abortError(signal: AbortSignal): Error {
  return signal.reason instanceof Error
    ? signal.reason
    : new DOMException("The operation was aborted.", "AbortError");
}

class BrowserStreamAdapter implements StreamAdapter {
  constructor(private readonly options: BrowserClientOptions) {}

  async stream(
    url: string,
    options: StreamRequestOptions,
    onMessage: (data: string, event?: string) => void,
    onError?: (error: Error) => void,
  ): Promise<void> {
    if (options.signal?.aborted) return;
    const session = new BrowserServerSession(this.options);
    try {
      await fetchEventSource(url, {
        fetch: (_input, init) => {
          const requestUrl = new URL(url);
          const lastEventId = new Headers(init?.headers).get("last-event-id");
          // The gateway prefers the query cursor over Last-Event-ID on reconnect.
          if (lastEventId) requestUrl.searchParams.set("after_event_id", lastEventId);
          return session.fetch(requestUrl.toString(), init ?? {}, undefined, options.signNativeRequest);
        },
        method: options.method ?? "GET",
        body: options.body,
        signal: options.signal,
        headers: {
          "Content-Type": "application/json",
          ...(session.token ? { Authorization: `Bearer ${session.token}` } : {}),
          ...(options.headers ?? {}),
        },
        async onopen(response) {
          if (options.signal?.aborted) return;
          const contentType = response.headers.get("content-type");
          if (response.ok && contentType?.startsWith(EventStreamContentType)) {
            options.onOpen?.();
            return;
          }
          const body = await response.text();
          throw httpFailure({
            method: options.method ?? "GET",
            status: response.status,
            statusText: response.statusText,
            body,
            url,
          });
        },
        onmessage(event) {
          if (options.signal?.aborted) return;
          if (event.data) {
            onMessage(event.data, event.event);
          }
        },
        onerror(error) {
          throw error;
        },
      });
    } catch (error) {
      const err = error instanceof Error ? error : new Error("Unknown stream error.");
      onError?.(err);
      throw err;
    }
  }
}

export function createBrowserTalosClient(options: BrowserClientOptions) {
  const computerRoutes = options.computerRoutes
    ? createBrowserComputerConnectionRegistry(options, options.computerRoutes)
    : undefined;
  return new TalosClient(
    new BrowserHttpAdapter(options),
    new BrowserStreamAdapter(options),
    options.baseUrl,
    new BrowserDesktopStreamAdapter(options),
    undefined,
    undefined,
    computerRoutes ? { computerRoutes } : undefined,
  );
}

function httpFailure(payload: {
  status: number;
  statusText: string;
  body: string;
  url: string;
  method: string;
}): Error {
  const apiError = parseTalosApiErrorBody(payload.body);
  if (apiError) {
    return new TalosApiError(apiError);
  }
  return new TalosHttpError(payload);
}

/** Admission credentials are sent once in the first frame, never in a URL. */
class BrowserDesktopStreamAdapter implements DesktopStreamAdapter {
  constructor(private readonly options: BrowserClientOptions) {}
  connect(grant: DesktopViewGrant): WebSocket {
    if (grant.ticket.startsWith("route:")) return connectDesktopSocket(grant);
    const url = `${this.options.baseUrl.replace(/\/$/, "")}/v1/desktop/stream`.replace(/^http/, "ws");
    const socket = new WebSocket(`${url}?streamId=${encodeURIComponent(grant.streamId)}`);
    socket.addEventListener("open", () => socket.send(JSON.stringify({ ticket: grant.ticket, accessToken: this.options.getToken?.() })), { once: true });
    return socket;
  }
}
export { createWebCryptoComputerRoutes, deferredWebCryptoRoutes, type TrustedComputerRoutes } from "./computer-routes-crypto";
