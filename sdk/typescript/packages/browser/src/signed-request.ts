import { HEADER_ROUTE_DEVICE_PROOF } from "@talos/sdk-core";

const encoder = new TextEncoder();

function base64url(bytes: ArrayBuffer) {
  return btoa(String.fromCharCode(...new Uint8Array(bytes))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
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

export async function signedRequest(
  url: string, init: RequestInit, sign: (binding: string) => Promise<string>,
) {
  const request = new Request(url, init);
  const { pathname, search } = new URL(request.url);
  const headers = request.headers;
  headers.delete("idempotency-key");
  headers.delete("last-event-id");
  request.signal.throwIfAborted();
  const body = request.body ? new Uint8Array(await request.arrayBuffer()) : undefined;
  request.signal.throwIfAborted();
  const binding = await computerRequestBinding(request.method, pathname + search, body ?? new Uint8Array(), headers);
  headers.set(HEADER_ROUTE_DEVICE_PROOF, await sign(binding));
  request.signal.throwIfAborted();
  return { ...init, headers, body };
}
