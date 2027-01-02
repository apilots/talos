import { scopedPreviewReader, type FilePreviewDescriptor, type TalosClient } from "@talos/sdk-core";

type Reader = NonNullable<ReturnType<typeof scopedPreviewReader>>;
const resources = new Map<string, Reader>();
const workerUrl = () => new URL(import.meta.env.BASE_URL + "preview-worker.js", location.href);

function decodePreviewPath(rawPath: string): string | undefined {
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

export function previewResource(url: string) {
  if (!url.includes("/_talos-preview/") || !URL.canParse(url)) return;
  const parsed = new URL(url);
  const directory = parsed.pathname.indexOf("/_talos-preview/");
  if (directory < 0 || parsed.origin !== location.origin) return;
  const root = parsed.pathname.indexOf("/", directory + "/_talos-preview/".length);
  if (root < 0) return;
  const scopePath = parsed.pathname.slice(0, root + 1);
  const read = resources.get(scopePath);
  if (!read) return;
  const path = decodePreviewPath(parsed.pathname.slice(root + 1));
  if (!path) return;
  return Object.assign((signal: AbortSignal, range?: string) =>
    read({ method: "GET", path, thumbnail: parsed.search === "?talos-thumbnail=1", range, signal }),
  { root: parsed.origin + scopePath });
}

async function forward(port: MessagePort, request: { path: string; method: "GET" | "HEAD"; range?: string },
  read: Reader) {
  const controller = new AbortController();
  port.onmessage = () => controller.abort();
  try {
    const response = await read({ ...request, signal: controller.signal });
    const headers = new Headers();
    for (const name of ["content-type", "content-range", "accept-ranges"]) {
      const value = response.headers.get(name);
      if (value) headers.set(name, value);
    }
    if (request.method === "HEAD") headers.set("content-length", response.headers.get("content-length") ?? "0");
    const { body, status } = response;
    port.postMessage({ body, status, headers: [...headers] }, body ? [body] : []);
  } catch {
    port.postMessage({ status: 403 });
  } finally {
    port.close();
  }
}

async function activate(scope: URL, path: string, read: Reader, lifetime: AbortSignal) {
  const registration = await navigator.serviceWorker.register(workerUrl(), { scope: scope.href });
  const worker = registration.installing ?? registration.waiting ?? registration.active;
  const remove = () => { void registration.unregister(); };
  if (!worker || lifetime.aborted) {
    remove();
    throw new Error("Preview is unavailable.");
  }
  lifetime.addEventListener("abort", remove, { once: true });
  window.addEventListener("pagehide", remove, { once: true, signal: lifetime });
  const timeout = AbortSignal.any([lifetime, AbortSignal.timeout(10_000)]);
  if (worker.state !== "activated") await new Promise<void>((resolve, reject) => {
    worker.addEventListener("statechange", () => {
      if (worker.state === "activated") resolve();
      if (worker.state === "redundant") reject(new Error("Preview worker failed."));
    }, { signal: timeout });
    timeout.addEventListener("abort", () => reject(new DOMException("Preview registration cancelled.", "AbortError")), { once: true });
  });
  // The registration is unique to this preview. Only its own worker can ask for resources.
  let frame: string | undefined;
  navigator.serviceWorker.addEventListener("message", event => {
    if (event.source !== worker) return;
    const request = event.data as { method?: string; range?: string; frame?: string } | undefined;
    if (!request?.frame || typeof request.frame !== "string") return;
    if (!event.ports[0]) {
      frame ??= request.frame;
      return;
    }
    if (request.frame !== frame || (request.method !== "GET" && request.method !== "HEAD") ||
        (request.range !== undefined && typeof request.range !== "string")) {
      event.ports[0].postMessage({ status: 403 });
      return;
    }
    const { method, range } = request;
    void forward(event.ports[0], { path, method, range }, read);
  }, { signal: lifetime });
  await new Promise<void>((resolve, reject) => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => { channel.port1.close(); resolve(); };
    timeout.addEventListener("abort", () => reject(new DOMException("Preview registration cancelled.", "AbortError")), { once: true });
    worker.postMessage("bind", [channel.port2]);
  });
}

async function exposePreview(descriptor: FilePreviewDescriptor, lifetime: AbortSignal) {
  const reader = scopedPreviewReader(descriptor);
  if (!reader) return descriptor;
  const scope = new URL("_talos-preview/" + crypto.randomUUID() + "/", workerUrl());
  const read: Reader = request => reader({ ...request, signal: AbortSignal.any([lifetime, request.signal]) });
  const mime = descriptor.metadata.mimeType.split(";")[0].toLowerCase();
  if (mime.startsWith("video/") || mime.startsWith("audio/")) {
    await activate(scope, descriptor.entryPath, read, lifetime);
  }
  lifetime.throwIfAborted();
  resources.set(scope.pathname, read);
  lifetime.addEventListener("abort", () => resources.delete(scope.pathname), { once: true });
  return { ...descriptor, resourceBaseUrl: scope.href };
}

/** The Web account owns its resources, including grants opened by short-lived scoped clients. */
export function installPreviewResources(client: TalosClient) {
  const leases = new Map<string, AbortController>();
  let epoch = 0;
  const forComputer = client.forComputer;
  client.forComputer = computerId => {
    const product = forComputer(computerId);
    const preview = product.files.preview;
    const key = (id: string) => JSON.stringify([computerId, id]);
    product.files.preview = {
      ...preview,
      async prepare(request) {
        const startEpoch = epoch;
        const descriptor = await preview.prepare(request);
        if (!scopedPreviewReader(descriptor)) return descriptor;
        if (epoch !== startEpoch) {
          void preview.close({ previewId: descriptor.previewId }).catch(() => undefined);
          throw new DOMException("The account changed.", "AbortError");
        }
        const id = key(descriptor.previewId);
        const lifetime = new AbortController();
        leases.get(id)?.abort();
        leases.set(id, lifetime);
        const expiry = setTimeout(() => lifetime.abort(), Math.max(0, descriptor.expiresAt * 1000 - Date.now()));
        lifetime.signal.addEventListener("abort", () => {
          clearTimeout(expiry);
          if (leases.get(id) === lifetime) leases.delete(id);
        }, { once: true });
        try {
          return await exposePreview(descriptor, lifetime.signal);
        } catch (error) {
          lifetime.abort();
          void preview.close({ previewId: descriptor.previewId }).catch(() => undefined);
          throw error;
        }
      },
      close(request, signal) {
        leases.get(key(request.previewId))?.abort();
        return preview.close(request, signal);
      },
    };
    return product;
  };
  return () => {
    epoch += 1;
    for (const lifetime of [...leases.values()]) lifetime.abort();
  };
}
