import type { HttpAdapter } from "../adapters";
import type { FilePreviewDescriptor } from "../types";

interface ReadOptions {
  path: string;
  method: "GET" | "HEAD";
  range?: string;
  thumbnail?: boolean;
  signal: AbortSignal;
}
type PreviewReader = (request: ReadOptions) => Promise<Response>;
const readers = new WeakMap<FilePreviewDescriptor, PreviewReader>();

/** Capture only the originating scoped transport. Never follow a Host-provided resource URL. */
export function bindPreviewReader(result: unknown, base: string, http: HttpAdapter) {
  const descriptor = result as FilePreviewDescriptor;
  // Paths are already decoded. Reject embedded escapes, but encode literal percent signs once.
  const invalid = (path: string) => typeof path !== "string" || path.split("/").some(part =>
    !part || part === "." || part === ".." || /[\\?#]|%[\da-f]{2}/i.test(part) || part.includes("\0"));
  if (typeof descriptor?.previewId !== "string" || !/^[a-zA-Z0-9_-]+$/.test(descriptor.previewId) ||
      !Number.isSafeInteger(descriptor.expiresAt) || invalid(descriptor.entryPath) ||
      (descriptor.document?.kind === "pdf" && invalid(descriptor.document.resourcePath))) {
    throw new Error("Invalid preview grant.");
  }
  const { previewId, expiresAt } = descriptor;
  readers.set(descriptor, async ({ path, range, method, signal, thumbnail }) => {
    if (expiresAt * 1000 <= Date.now() || (method !== "GET" && method !== "HEAD") || invalid(path)) {
      throw new Error("Invalid preview request.");
    }
    const query = thumbnail && !range && method === "GET" ? "?talos-thumbnail=1" : "";
    return http.request<Response>(base + "/" + previewId + "/" + path.split("/").map(encodeURIComponent).join("/") + query, {
      method, signal, responseType: "resource", headers: range ? { Range: range } : {},
    });
  });
}

export function scopedPreviewReader(descriptor: FilePreviewDescriptor) {
  return readers.get(descriptor);
}
