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

/** Package static resources from the same grant into an opaque, script-free srcdoc. */
export async function previewHtml(url: string, root: string, signal: AbortSignal) {
  const read = previewResource(url);
  if (!read) throw new Error("Preview grant unavailable.");
  const response = await read(signal);
  if (!response.ok) throw new Error("Preview document unavailable.");
  const template = document.createElement("template");
  template.innerHTML = await response.text();
  template.content.querySelectorAll("base,script,iframe,frame,object,embed,meta,svg,math,template,noscript").forEach(node => node.remove());
  const nodes = [...template.content.querySelectorAll("*")];
  let remaining = 64;
  for (const node of nodes) {
    const image = node.localName === "img";
    const stylesheet = node.localName === "link" && node.getAttribute("rel")?.toLowerCase() === "stylesheet";
    const reference = node.getAttribute(image ? "src" : "href")?.trim();
    for (const attr of [...node.attributes]) {
      if (/^(?:on|src|href|xlink:|poster|background|action|formaction|ping|target|data$)/i.test(attr.name)) node.removeAttribute(attr.name);
    }
    if (!(image || stylesheet) || !reference || reference.startsWith("#") || reference.startsWith("//") ||
        /^[a-z][a-z0-9+.-]*:/i.test(reference) || reference.includes("\\") || remaining <= 0) continue;
    let asset: URL;
    try {
      asset = reference.startsWith("/") ? new URL(reference.slice(1), root) : new URL(reference, url);
    } catch {
      continue;
    }
    if (!asset.href.startsWith(root)) continue;
    const resource = previewResource(asset.href);
    if (!resource) continue;
    remaining--;
    try {
      const result = await resource(signal);
      const type = result.headers.get("content-type")?.split(";")[0].toLowerCase();
      if (result.ok && image && type?.startsWith("image/")) {
        node.setAttribute("src", await imageData(await result.blob(), signal));
      } else if (result.ok && stylesheet && type === "text/css") {
        const style = document.createElement("style");
        style.textContent = (await result.text()).replace(/<\/style/gi, "<\\/style");
        node.replaceWith(style);
      } else await result.body?.cancel();
    } catch {
      signal.throwIfAborted();
    }
  }
  const policy = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'";
  return `<!doctype html><meta http-equiv="Content-Security-Policy" content="${policy}">${template.innerHTML}`;
}
