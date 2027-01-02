import { type HttpRequestOptions, HEADER_ROUTE_DEVICE_PROOF } from "@talos/sdk-core";

const encoder = new TextEncoder();

function base64url(bytes: ArrayBuffer | Uint8Array) {
  return btoa(String.fromCharCode(...new Uint8Array(bytes))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export function abortError(signal: AbortSignal): Error {
  return signal.reason instanceof Error
    ? signal.reason
    : new DOMException("The operation was aborted.", "AbortError");
}

export function raceAbort<T>(promise: Promise<T>, signal?: AbortSignal | null): Promise<T> {
  if (signal?.aborted) {
    promise.catch(() => undefined);
    return Promise.reject(abortError(signal));
  }
  if (!signal) return promise;
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(abortError(signal));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error instanceof Error ? error : new Error(String(error)));
      },
    );
  });
}

function yieldEventLoop(signal: AbortSignal): Promise<void> {
  if (signal.aborted) return Promise.reject(abortError(signal));
  return new Promise<void>((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(abortError(signal));
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, 0);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

export async function deviceAccessBinding(token: string) {
  return "talos.device-access.v1." + base64url(await crypto.subtle.digest("SHA-256", encoder.encode(token)));
}

/** Length framing matches Gateway and Connections. Never hash a second serialization. */
export async function computerRequestBinding(
  method: string, path: string, body: Uint8Array, headers: Headers,
) {
  const fields = [
    encoder.encode(method.toUpperCase()), encoder.encode(path), body,
    encoder.encode(headers.get("content-type")?.trim() ?? ""),
    encoder.encode(headers.get("range")?.trim() ?? ""),
  ];
  const framed = new Uint8Array(fields.reduce((size, bytes) => size + 8 + bytes.length, 0));
  const view = new DataView(framed.buffer);
  let offset = 0;
  for (const bytes of fields) {
    view.setBigUint64(offset, BigInt(bytes.length));
    framed.set(bytes, offset + 8);
    offset += bytes.length + 8;
  }
  return "v2:" + base64url(await crypto.subtle.digest("SHA-256", framed));
}

function createMultipartBoundary(): string {
  const random = new Uint8Array(16);
  crypto.getRandomValues(random);
  let hex = "";
  for (const byte of random) hex += byte.toString(16).padStart(2, "0");
  return `----talosformboundary${hex}`;
}

function normalizeLineBreaks(value: string): string {
  return value.replace(/\r\n|\r|\n/g, "\r\n");
}

function escapeMultipartQuoted(value: string): string {
  return value.replace(/\r/g, "%0D").replace(/\n/g, "%0A").replace(/"/g, "%22");
}

/** Build a deterministic, zero-copy composite Blob for multipart FormData. */
function encodeMultipartFormData(formData: FormData): { body: Blob; contentType: string } {
  const boundary = createMultipartBoundary();
  const parts: BlobPart[] = [];
  for (const [rawName, value] of formData.entries()) {
    const name = escapeMultipartQuoted(normalizeLineBreaks(rawName));
    if (typeof value === "string") {
      parts.push(
        `--${boundary}\r\nContent-Disposition: form-data; name="${name}"\r\n\r\n${normalizeLineBreaks(value)}\r\n`,
      );
    } else {
      const filename = escapeMultipartQuoted(
        "name" in value && typeof value.name === "string" ? value.name : "blob",
      );
      const partType = (value.type || "application/octet-stream").replace(/[\r\n]/g, "");
      parts.push(
        `--${boundary}\r\nContent-Disposition: form-data; name="${name}"; filename="${filename}"\r\nContent-Type: ${partType}\r\n\r\n`,
        value,
        "\r\n",
      );
    }
  }
  parts.push(`--${boundary}--\r\n`);
  const contentType = `multipart/form-data; boundary=${boundary}`;
  return { body: new Blob(parts, { type: contentType }), contentType };
}
// Fetch request streams require HTTP/2 or later in browsers. A prior response
// on this origin can establish support. Never replay a dispatched upload.
function supportsStreaming(url: string) {
  if (typeof window === "undefined" && typeof process !== "undefined" && process.versions?.node) return true;
  if (typeof performance?.getEntriesByType !== "function") return false;
  const origin = new URL(url).origin;
  if (origin === "null") return false;
  const entries = [
    ...performance.getEntriesByType("navigation"),
    ...performance.getEntriesByType("resource"),
  ];
  let latestProtocol: string | undefined;
  for (const entry of entries) {
    if (entry.name !== origin && !entry.name.startsWith(origin + "/")) continue;
    const protocol = (entry as PerformanceResourceTiming).nextHopProtocol;
    if (protocol) latestProtocol = protocol;
  }
  if (!latestProtocol || !/^h[23]/i.test(latestProtocol)) return false;
  try {
    const init = { method: "POST", body: new ReadableStream(), duplex: "half" };
    return !new Request(url, init).headers.has("content-type");
  } catch {
    return false;
  }
}

type UploadProgress = NonNullable<HttpRequestOptions["onUploadProgress"]>;

async function uploadBinding(request: Request, path: string, body: Blob) {
  const { sha256 } = await import("@noble/hashes/sha2.js");
  const hash = sha256.create();
  const length = new DataView(new ArrayBuffer(8));
  function prefix(size: number) {
    length.setBigUint64(0, BigInt(size));
    hash.update(new Uint8Array(length.buffer));
  }
  function field(value: string) {
    const bytes = encoder.encode(value);
    prefix(bytes.length);
    hash.update(bytes);
  }
  const totalSize = body.size;
  field(request.method.toUpperCase());
  field(path);
  prefix(totalSize);
  const chunkSize = 256 * 1024;
  let lastYield = performance.now();
  for (let offset = 0; offset < totalSize; offset += chunkSize) {
    request.signal.throwIfAborted();
    // Some runtimes fulfill Blob reads in microtasks. Yield for UI, SSE and abort.
    if (performance.now() - lastYield >= 12) {
      await yieldEventLoop(request.signal);
      lastYield = performance.now();
    }
    const end = Math.min(offset + chunkSize, totalSize);
    const expected = end - offset;
    const chunk = await raceAbort(body.slice(offset, end).arrayBuffer(), request.signal);
    request.signal.throwIfAborted();
    if (chunk.byteLength !== expected) {
      throw new Error("Upload source changed while hashing.");
    }
    hash.update(new Uint8Array(chunk));
  }
  field(request.headers.get("content-type")?.trim() ?? "");
  field(request.headers.get("range")?.trim() ?? "");
  return "v2:" + base64url(hash.digest());
}

function uploadStream(body: Blob, signal: AbortSignal, onProgress: UploadProgress) {
  const totalBytes = body.size;
  let loadedBytes = 0;
  let cancelled = false;
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      if (cancelled) return;
      signal.throwIfAborted();
      if (loadedBytes >= totalBytes) {
        controller.close();
        return;
      }
      const end = Math.min(loadedBytes + 64 * 1024, totalBytes);
      const expected = end - loadedBytes;
      const chunk = await raceAbort(body.slice(loadedBytes, end).arrayBuffer(), signal);
      if (cancelled) return;
      signal.throwIfAborted();
      if (chunk.byteLength !== expected) {
        throw new Error("Upload source changed while reading.");
      }
      controller.enqueue(new Uint8Array(chunk));
      loadedBytes += chunk.byteLength;
      if (loadedBytes === totalBytes) controller.close();
      onProgress({ loadedBytes, totalBytes });
    },
    cancel() {
      cancelled = true;
    },
  }, { highWaterMark: 0 });
}

export function reportBufferedUpload(body: BodyInit | null | undefined, onProgress?: UploadProgress) {
  const size = body instanceof Blob ? body.size : body instanceof Uint8Array ? body.byteLength : undefined;
  if (size !== undefined) onProgress?.({ loadedBytes: size, totalBytes: size });
}

export async function signedRequest(
  url: string, init: RequestInit, sign: (binding: string) => Promise<string>,
  onProgress?: UploadProgress,
) {
  const multipart = init.body instanceof FormData ? encodeMultipartFormData(init.body) : undefined;
  const request = new Request(url, multipart ? { ...init, body: multipart.body } : init);
  const { pathname, search } = new URL(request.url);
  const headers = request.headers;
  headers.delete("idempotency-key");
  headers.delete("last-event-id");
  request.signal.throwIfAborted();
  if (multipart) {
    headers.set("content-type", multipart.contentType);
    const binding = await uploadBinding(request, pathname + search, multipart.body);
    request.signal.throwIfAborted();
    headers.set(HEADER_ROUTE_DEVICE_PROOF, await raceAbort(sign(binding), request.signal));
    request.signal.throwIfAborted();
    if (onProgress && supportsStreaming(request.url)) {
      return { ...init, headers, body: uploadStream(multipart.body, request.signal, onProgress), duplex: "half" };
    }
    return { ...init, headers, body: multipart.body };
  }
  const body = request.body ? new Uint8Array(await raceAbort(request.arrayBuffer(), request.signal)) : undefined;
  request.signal.throwIfAborted();
  const binding = await computerRequestBinding(request.method, pathname + search, body ?? new Uint8Array(), headers);
  headers.set(HEADER_ROUTE_DEVICE_PROOF, await raceAbort(sign(binding), request.signal));
  request.signal.throwIfAborted();
  return { ...init, headers, body };
}
