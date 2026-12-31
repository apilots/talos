import { parseTalosJson, type HttpRequestOptions } from "@talos/sdk-core";

export async function readProductResponse<T>(
  response: Response, options: HttpRequestOptions | undefined, readEnvelope: () => Promise<T>,
): Promise<T> {
  if (options?.responseType === "resource") return response as T;
  if (response.ok && options?.responseType === "json") return parseTalosJson(await response.text()) as T;
  if (response.ok && options?.responseType === "partialBytes") {
    const range = /^bytes=(\d+)-(\d+)$/.exec(new Headers(options.headers).get("Range") ?? "");
    const returned = response.headers.get("Content-Range");
    const size = Number(returned?.split("/")[1]);
    const start = Number(range?.[1]);
    const last = Math.min(Number(range?.[2]), size - 1);
    if (response.status !== 206 || !Number.isSafeInteger(size) || start > last || returned !== `bytes ${start}-${last}/${size}`) {
      throw new Error("Expected a matching partial preview response.");
    }
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (bytes.byteLength !== last - start + 1) throw new Error("Incomplete preview response.");
    return bytes as T;
  }
  return readEnvelope();
}
