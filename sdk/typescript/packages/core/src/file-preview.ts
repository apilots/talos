import { decodeFileBytes } from "./file-content";
import decodeUriComponent from "decode-uri-component";
import type { FilePreviewPrepareRequest, FilePreviewDescriptor, FilePreviewReadRequest, FilePreviewContent, FilePreviewCloseRequest, FilePreviewCloseResponse, FilePreviewMetadata } from "./types";

export interface FilePreviewTransport {
  prepare(request: FilePreviewPrepareRequest): Promise<FilePreviewDescriptor>;
  read(request: FilePreviewReadRequest, signal?: AbortSignal): Promise<FilePreviewContent>;
  close(request: FilePreviewCloseRequest, signal?: AbortSignal): Promise<FilePreviewCloseResponse>;
}

/** A single-use byte stream with current source metadata. */
export interface FilePreviewStream { metadata: FilePreviewMetadata; chunks: AsyncIterable<Uint8Array> }

/** Native transports use preview RPC. HTTP can read the same range as binary data. */
export function createFilePreviewClient(
  transport: FilePreviewTransport,
  resourceUrl: (preview: FilePreviewDescriptor, path: string) => string,
  readRange?: (parts: string[], offset: number, end: number, signal?: AbortSignal) => Promise<Uint8Array>,
) {
  const readBytes = async (request: FilePreviewReadRequest, signal?: AbortSignal) => {
    const part = await transport.read(request, signal);
    const data = decodeFileBytes(part.dataBase64);
    if (part.offset !== request.offset || data.byteLength > request.limit || (request.limit > 0 && request.offset < part.metadata.sizeBytes && data.byteLength === 0)) throw new Error("Preview content changed during the read.");
    return { metadata: part.metadata, offset: part.offset, data };
  };
  const stream = async (preview: Pick<FilePreviewDescriptor, "previewId" | "entryPath">, path = preview.entryPath, signal?: AbortSignal): Promise<FilePreviewStream> => {
    const metadata = (await readBytes({ previewId: preview.previewId, resourcePath: path, offset: 0, limit: 0 }, signal)).metadata;
    async function* chunks() {
      for (let offset = 0; offset < metadata.sizeBytes;) {
        const part = await readBytes({ previewId: preview.previewId, resourcePath: path, offset, limit: Math.min(1024 * 1024, metadata.sizeBytes - offset) }, signal);
        if (part.metadata.sizeBytes !== metadata.sizeBytes) throw new Error("Preview content changed during the read.");
        offset += part.data.byteLength;
        yield part.data;
      }
    }
    return { metadata, chunks: chunks() };
  };
  return {
    ...transport,
    readBytes,
    async readResource(request: FilePreviewReadRequest, signal?: AbortSignal) {
      const { previewId, resourcePath, offset, limit } = request;
      const parts = [previewId, ...resourcePath.split("/")];
      if (parts.some(part => !part || part === "." || part === ".." || /[\\/]/.test(part))) {
        throw new Error("Invalid preview resource path.");
      }
      const end = offset + limit - 1;
      if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(limit) || limit < 1 || !Number.isSafeInteger(end)) {
        throw new Error("Invalid preview byte range.");
      }
      if (readRange) return readRange(parts, offset, end, signal);
      const { data, metadata } = await readBytes(request, signal);
      if (offset >= metadata.sizeBytes || data.byteLength !== Math.min(limit, metadata.sizeBytes - offset)) {
        throw new Error("Incomplete preview response.");
      }
      return data;
    },
    stream,
    resolvePath: resolvePreviewResourcePath,
    resourceUrl: (preview: FilePreviewDescriptor, path = preview.entryPath) => resourceUrl(preview, path),
    async content(preview: Pick<FilePreviewDescriptor, "previewId" | "entryPath">, path = preview.entryPath, signal?: AbortSignal): Promise<Uint8Array> {
      const resource = await stream(preview, path, signal);
      const bytes = new Uint8Array(resource.metadata.sizeBytes);
      let offset = 0;
      for await (const part of resource.chunks) { bytes.set(part, offset); offset += part.byteLength; }
      return bytes;
    },
  };
}

const SCHEME_RE = /^[a-z][a-z\d+.-]*:/i;
const ROOT_FILE_LINE_RE = /^[^:/\s]+\.[a-z][^:/\s]*:[1-9]\d*(?::[1-9]\d*)?$/i;

/** Match a root-level filename with a line citation such as `report.md:12` or `lib.rs:27:5`. */
export function isRootFileLineCitation(value: string): boolean {
  return ROOT_FILE_LINE_RE.test(value);
}

/** Distinguish local file paths and citations from explicit URL schemes and fragments. */
export function isLocalFileReference(value: string): boolean {
  if (!value || value.startsWith("#") || value.startsWith("//")) return false;
  if (/^file:\/\//i.test(value)) return true;
  return !SCHEME_RE.test(value) || ROOT_FILE_LINE_RE.test(value);
}

/** Decode and validate a slash-separated preview resource path without traversal or control segments. */
export function decodePreviewPath(rawPath: string): string | undefined {
  if (!rawPath) return undefined;
  const decoded: string[] = [];
  for (const segment of rawPath.split("/")) {
    if (!segment) return undefined;
    let part: string;
    try {
      part = decodeURIComponent(segment);
    } catch {
      return undefined;
    }
    if (!part || part === "." || part === ".." || part.includes("/") || part.includes("\\") || part.includes("\0")) {
      return undefined;
    }
    decoded.push(part);
  }
  return decoded.join("/");
}

/** Resolve a document reference with the browser's URL rules, within its root.
 * External schemes remain the caller's explicit link-opening policy. */
export function resolvePreviewResourcePath(fromPath: string, reference: string): string | undefined {
  if (SCHEME_RE.test(reference) || reference.startsWith("//")) return undefined;
  const base = new URL(fromPath.split("/").map(encodeURIComponent).join("/"), "https://preview.invalid/");
  return decodeUriComponent(new URL(reference, base).pathname.slice(1));
}

function resolveFileCitationPath(fromPath: string, raw: string): string {
  const directory = fromPath.slice(0, fromPath.lastIndexOf("/") + 1);
  const absolute = directory.startsWith("/");
  const resolved: string[] = [];
  for (const segment of (directory + decodeUriComponent(raw)).split("/")) {
    if (segment === "" || segment === ".") continue;
    if (segment !== "..") resolved.push(segment);
    else if (resolved.length && resolved.at(-1) !== "..") resolved.pop();
    else if (!absolute) resolved.push(segment);
  }
  return (absolute ? "/" : "") + resolved.join("/");
}

export interface FilePreviewReference { path: string; line?: number }
/** File citation syntax is resolved once for all shells. It never selects a
 * Computer or authorizes a root; those remain the saved session's responsibility. */
export function parseFilePreviewReference(reference: string, options: { fromPath?: string } = {}): FilePreviewReference {
  if (!isLocalFileReference(reference)) return { path: reference };
  let path = reference;
  let hash = "";
  if (/^file:\/\//i.test(reference)) {
    const url = new URL(reference);
    if (url.hostname && url.hostname !== "localhost") throw new Error("Remote file URL hosts are unsupported.");
    path = decodeUriComponent(url.pathname).replace(/^\/([A-Za-z]:\/)/, "$1"); hash = url.hash;
  } else {
    const index = reference.indexOf("#");
    if (index >= 0) { path = reference.slice(0, index); hash = reference.slice(index); }
  }
  const suffix = /^(.*?):([1-9]\d*)(?::\d+)?$/.exec(path);
  const line = /^#L([1-9]\d*)$/.exec(hash)?.[1] ?? suffix?.[2];
  const raw = suffix?.[1] ?? path;
  // Citations keep filesystem absolute paths; only document assets use URL-root semantics.
  const resolved = /^file:\/\//i.test(reference) ? raw : raw.startsWith("/") || options.fromPath === undefined ? decodeUriComponent(raw) : resolveFileCitationPath(options.fromPath, raw);
  return { path: resolved, ...(line && Number.isSafeInteger(Number(line)) ? { line: Number(line) } : {}) };
}
