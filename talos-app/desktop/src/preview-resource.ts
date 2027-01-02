import { DESKTOP_CLOUD_ORIGIN } from "@talos/sdk-app-server/desktop";

export function previewHeaders(): Headers {
  return new Headers({
    "Accept-Ranges": "bytes", "Cache-Control": "no-store", "Referrer-Policy": "no-referrer",
    "X-Content-Type-Options": "nosniff", "Content-Security-Policy": "sandbox allow-scripts allow-forms",
    "Access-Control-Allow-Origin": "*", "Access-Control-Expose-Headers": "Content-Length, Content-Range, Accept-Ranges",
  });
}

/** Bind binary reads to the same authenticated computer and grant as prepare.
 * Never send credentials to a resource URL supplied by a Host or renderer. */
export function cloudPreviewResource(
  transport: typeof fetch,
  computer: string,
  grant: string,
  getToken: () => string | undefined,
) {
  return async (path: string, request: Request, lifetime: AbortSignal): Promise<Response> => {
    const segments = path.split("/");
    if (
      !path ||
      !/^[a-zA-Z0-9_-]+$/.test(grant) ||
      segments.some(s => !s || s === "." || s === ".." || s.includes("\\") || s.includes("\0"))
    ) {
      return new Response(null, { status: 400 });
    }
    const signal = AbortSignal.any([request.signal, lifetime]);
    if (signal.aborted) return new Response(null, { status: 404 });
    const token = getToken()?.trim();
    if (!token) return new Response(null, { status: 401 });
    // Forward only the gallery hint. Renderer query parameters stay local.
    const card = request.method === "GET" && !request.headers.has("range")
      && new URL(request.url).search === "?talos-thumbnail=1";
    const url = `${DESKTOP_CLOUD_ORIGIN}/v1/file-previews/resources/${grant}/${segments.map(encodeURIComponent).join("/")}${card ? "?talos-thumbnail=1" : ""}`;
    const headers = new Headers({ authorization: `Bearer ${token}`, "x-talos-computer": computer });
    const range = request.headers.get("range");
    if (range) headers.set("range", range);
    const start = performance.now();
    const response = await transport(url, { method: request.method, headers, signal, redirect: "error" });
    if (signal.aborted || (response.status !== 200 && response.status !== 206)) {
      await response.body?.cancel();
      if (signal.aborted) return new Response(null, { status: 404 });
      if (response.status === 416) {
        const headers = previewHeaders();
        const range = response.headers.get("content-range");
        if (range) headers.set("content-range", range);
        return new Response(null, { status: 416, headers });
      }
      console.warn("Remote preview resource failed", { status: response.status, range: !!range, elapsedMs: Math.round(performance.now() - start) });
      return new Response(null, { status: response.status >= 400 ? response.status : 502 });
    }
    const safe = previewHeaders();
    if (response.headers.get("accept-ranges") === "none") safe.set("accept-ranges", "none");
    for (const name of ["content-type", "content-length", "content-range"]) {
      // Fetch decodes compressed bodies before Electron receives the stream.
      if (name === "content-length" && response.headers.has("content-encoding")) continue;
      const value = response.headers.get(name);
      if (value !== null) safe.set(name, value);
    }
    return new Response(response.body, { status: response.status, headers: safe });
  };
}
