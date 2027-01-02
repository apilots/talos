import { previewResource } from "./preview-resources";

function imageData(data: Blob, signal: AbortSignal) {
  return new Promise<string>((resolve, reject) => {
    signal.throwIfAborted();
    const reader = new FileReader();
    const abort = () => reader.abort();
    signal.addEventListener("abort", abort, { once: true });
    reader.onloadend = () => {
      signal.removeEventListener("abort", abort);
      if (typeof reader.result === "string") resolve(reader.result);
      else reject(new Error("Preview image unavailable."));
    };
    reader.readAsDataURL(data);
  });
}

/** Resolve only resources within this grant. URLs remain in the parent. */
function scopedUrl(reference: string, url: string, root: string) {
  if (!reference || reference.startsWith("//") || reference.includes("\\") ||
      /^[a-z][a-z0-9+.-]*:/i.test(reference)) return;
  try {
    const asset = reference.startsWith("/") ? new URL(reference.slice(1), root) : new URL(reference, url);
    if (asset.origin !== new URL(root).origin || !asset.href.startsWith(root) ||
        asset.username || asset.password || asset.search || asset.hash || !previewResource(asset.href)) return;
    return asset.href;
  } catch {
    return;
  }
}

function scriptJson(value: unknown) {
  return JSON.stringify(value).replace(/</g, "\\u003c").replace(/\u2028/g, "\\u2028").replace(/\u2029/g, "\\u2029");
}

/** Package authorized assets into an opaque frame without exposing grant URLs. */
export async function previewHtml(url: string, root: string, signal: AbortSignal) {
  const read = previewResource(url);
  if (!read || read.root !== root) throw new Error("Preview grant unavailable.");
  const response = await read(signal);
  if (!response.ok || response.headers.get("content-type")?.split(";")[0].toLowerCase() !== "text/html") {
    throw new Error("Preview document unavailable.");
  }
  const template = document.createElement("template");
  template.innerHTML = await response.text();
  template.content.querySelectorAll("base,iframe,frame,frameset,object,embed,meta,svg,math,template,noscript").forEach(node => node.remove());
  const scripts: string[] = [];
  const links: string[] = [];
  const pageId = crypto.randomUUID();
  const nonce = crypto.randomUUID().replace(/-/g, "");
  const policyName = `talos-preview-${nonce}`;
  let remaining = 64;
  for (const node of [...template.content.querySelectorAll("*")]) {
    const tag = node.localName;
    const image = tag === "img";
    const script = tag === "script";
    const stylesheet = tag === "link" && node.getAttribute("rel")?.toLowerCase() === "stylesheet";
    const anchor = tag === "a";
    const reference = node.getAttribute(image || script ? "src" : "href")?.trim() ?? "";
    for (const attr of [...node.attributes]) {
      if (/^(?:on|src|href|xlink:|poster|background|action|formaction|ping|target|data$|srcdoc|nonce|integrity|crossorigin|download)/i.test(attr.name) ||
          attr.name.toLowerCase().startsWith("data-talos-")) node.removeAttribute(attr.name);
    }
    if (script) node.remove();
    if (tag === "link" && !stylesheet) node.remove();
    const asset = scopedUrl(reference, url, root);
    if (anchor) {
      if (asset && /\.html?$/i.test(new URL(asset).pathname)) {
        const index = links.push(asset) - 1;
        node.setAttribute("href", "#");
        node.setAttribute("data-talos-link", String(index));
      }
      continue;
    }
    if (!(image || stylesheet || script) || !asset || remaining <= 0) continue;
    // Inline and module scripts are deliberately excluded. Classic external scripts
    // are loaded from the grant and executed after the document has been parsed.
    if (script && node.getAttribute("type") && node.getAttribute("type") !== "text/javascript") continue;
    const resource = previewResource(asset);
    if (!resource || resource.root !== root) continue;
    remaining--;
    try {
      const result = await resource(signal);
      const type = result.headers.get("content-type")?.split(";")[0].trim().toLowerCase();
      if (result.ok && image && type?.startsWith("image/")) {
        node.setAttribute("src", await imageData(await result.blob(), signal));
      } else if (result.ok && stylesheet && type === "text/css") {
        const style = document.createElement("style");
        style.textContent = (await result.text()).replace(/<\/style/gi, "<\\/style");
        node.replaceWith(style);
      } else if (result.ok && script && (type === "text/javascript" || type === "application/javascript" ||
                 type === "application/x-javascript")) {
        scripts.push(await result.text());
      } else await result.body?.cancel();
    } catch {
      signal.throwIfAborted();
    }
  }
  // Only inline bootstrap and grant-loaded scripts can execute. No URL-bearing
  // script source, connection, form submission, or nested browsing context is allowed.
  const policy = `default-src 'none'; script-src 'nonce-${nonce}'; img-src data:; style-src 'unsafe-inline'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; require-trusted-types-for 'script'; trusted-types ${policyName}`;
  const bootstrap = `(() => {
    const page = ${scriptJson(pageId)};
    const scripts = ${scriptJson(scripts)};
    const nonce = ${scriptJson(nonce)};
    const trusted = window.trustedTypes?.createPolicy(${scriptJson(policyName)}, { createScript: source => source });
    const append = Node.prototype.appendChild;
    const create = Document.prototype.createElement;
    const setText = Object.getOwnPropertyDescriptor(HTMLScriptElement.prototype, "text").set;
    const post = window.parent.postMessage.bind(window.parent);
    const prevent = event => { if (event.cancelable) event.preventDefault(); };
    if (window.navigation) window.navigation.addEventListener("navigate", prevent);
    document.addEventListener("click", event => {
      const anchor = event.target instanceof Element ? event.target.closest("a") : null;
      if (!anchor) return;
      event.preventDefault();
      const index = anchor.getAttribute("data-talos-link");
      if (index !== null && /^(0|[1-9][0-9]*)$/.test(index)) {
        post({ type: "talos-preview-link", page, index: Number(index) }, "*");
      }
    }, true);
    document.addEventListener("DOMContentLoaded", () => {
      for (const source of scripts) {
        const script = create.call(document, "script");
        script.nonce = nonce;
        setText.call(script, trusted ? trusted.createScript(source) : source);
        append.call(document.head, script);
        script.remove();
      }
    }, { once: true });
  })();`;
  if (!scripts.length && !links.length) {
    const staticPolicy = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";
    return { pageId, links, interactive: false,
      html: `<!doctype html><meta http-equiv="Content-Security-Policy" content="${staticPolicy}">${template.innerHTML}` };
  }
  // Enforce both policies. The second blocks remote script URLs even if an
  // authorized script reuses its nonce in a browser without Trusted Types.
  const documentHtml = `<!doctype html><meta http-equiv="Content-Security-Policy" content="${policy}"><meta http-equiv="Content-Security-Policy" content="script-src 'unsafe-inline'"><script nonce="${nonce}">${bootstrap}</script>${template.innerHTML}`;
  // The trusted outer frame denies frame navigation through its CSP. An inner
  // opaque frame runs the document, while the outer frame relays link indices.
  const relay = `(() => {
    const page = ${scriptJson(pageId)};
    const count = ${links.length};
    const trusted = window.trustedTypes?.createPolicy(${scriptJson(policyName)}, { createHTML: source => source });
    const frame = document.createElement("iframe");
    frame.title = "Preview document";
    frame.setAttribute("sandbox", "allow-scripts");
    frame.referrerPolicy = "no-referrer";
    frame.style.cssText = "display:block;width:100%;height:100%;border:0";
    window.addEventListener("message", event => {
      if (event.source !== frame.contentWindow || event.origin !== "null") return;
      const message = event.data;
      if (!message || message.type !== "talos-preview-link" || message.page !== page ||
          !Number.isSafeInteger(message.index) || message.index < 0 || message.index >= count) return;
      window.parent.postMessage({ type: "talos-preview-link", page, index: message.index }, "*");
    });
    const source = ${scriptJson(documentHtml)};
    frame.srcdoc = trusted ? trusted.createHTML(source) : source;
    document.body.appendChild(frame);
  })();`;
  const html = `<!doctype html><meta http-equiv="Content-Security-Policy" content="${policy}"><style>html,body{width:100%;height:100%;margin:0;overflow:hidden}</style><body><script nonce="${nonce}">${relay}</script></body>`;
  return { pageId, links, html, interactive: true };
}
