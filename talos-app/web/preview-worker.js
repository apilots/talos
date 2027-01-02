// A random, per-player scope. Only a fixed, script-free player is navigable.
// A media request can read the single resource bound by the owning Web tab.
if (!/\/_talos-preview\/[0-9a-f-]{36}\/$/.test(self.registration.scope)) {
  throw new Error("Invalid preview worker scope.");
}
let owner;
let frame;
self.addEventListener("message", event => {
  if (owner || event.data !== "bind" || event.source?.frameType !== "top-level") return;
  owner = event.source.id;
  event.ports[0].postMessage("ready");
});

self.addEventListener("fetch", event => {
  event.respondWith(resource(event).catch(() => new Response(null, { status: 403 })));
});

async function resource(event) {
  const request = event.request;
  const scope = self.registration.scope;
  const method = request.method;
  const deny = () => new Response(null, { status: 403 });
  if (!request.url.startsWith(scope) || !["GET", "HEAD"].includes(method)) return deny();
  if (request.mode === "navigate") {
    if (!owner || frame || request.destination !== "iframe" || !event.resultingClientId) return deny();
    const client = await self.clients.get(owner);
    if (!client) return deny();
    frame = event.resultingClientId;
    client.postMessage({ frame });
    const player = '<!doctype html><style>body{margin:0;background:#111}video{width:100%;height:100vh}</style>' +
      '<video controls src="stream?owner=' + encodeURIComponent(owner) + '"></video>';
    return new Response(player, {
      headers: {
        "content-type": "text/html;charset=utf-8", "cache-control": "no-store", "referrer-policy": "no-referrer",
        "content-security-policy": "sandbox allow-same-origin; default-src 'none'; media-src " + scope + "; style-src 'unsafe-inline'; frame-ancestors 'self'",
      },
    });
  }
  if (!event.clientId || request.destination !== "video" || !new URL(request.url).pathname.endsWith("/stream")) return deny();
  // A worker can be stopped while playback is paused. The owning tab retains
  // the authoritative frame id and checks it on every range after restart.
  const client = await self.clients.get(new URL(request.url).searchParams.get("owner"));
  if (!client) {
    await self.registration.unregister();
    return deny();
  }
  const range = request.headers.get("range") ?? undefined;
  const { port1, port2 } = new MessageChannel();
  const result = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => { port1.postMessage("cancel"); reject(); }, 30000);
    port1.onmessage = e => { clearTimeout(timer); resolve(e.data); };
    request.signal.addEventListener("abort", () => { clearTimeout(timer); port1.postMessage("cancel"); reject(); }, { once: true });
    client.postMessage({ method, range, frame: event.clientId }, [port2]);
  });
  port1.close();
  if (![200, 206, 416].includes(result.status)) return deny();
  const headers = new Headers(result.headers);
  headers.set("cache-control", "no-store");
  headers.set("referrer-policy", "no-referrer");
  headers.set("x-content-type-options", "nosniff");
  headers.set("content-security-policy", "sandbox; default-src 'none'");
  return new Response(result.body, { status: result.status, headers });
}
