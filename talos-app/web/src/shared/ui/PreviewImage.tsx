import { useEffect, useRef, useState, type ComponentProps } from "react";
import { previewResource } from "@/shared/api/preview-resources";

// Derivatives trade Host CPU for fewer bytes. Keep loopback, local Desktop,
// signed resources and other transports on their original URLs.
function coverUrl(url: string) {
  if (/[?#]/.test(url)) return url;
  if (url.startsWith("talos-preview://server-")) return url + "?talos-thumbnail=1";
  if (!/^https?:\/\//.test(url) || !URL.canParse(url)) return url;
  const host = new URL(url).hostname;
  if (host === "localhost" || host.endsWith(".localhost") || host.startsWith("127.") || host === "[::1]") return url;
  return url + "?talos-thumbnail=1";
}

/** Keep SVG and other active content out of same-origin blob documents. */
export function PreviewImage({ src: original, thumbnail, alt, onFailure, ...props }: Omit<ComponentProps<"img">, "onError"> & { thumbnail?: boolean; onFailure?: (error?: unknown) => void }) {
  const src = thumbnail && original ? coverUrl(original) : original;
  const [image, setImage] = useState<{ url: string; data: string }>();
  const failure = useRef(onFailure);
  useEffect(() => { failure.current = onFailure; }, [onFailure]);
  useEffect(() => {
    const read = src && previewResource(src);
    if (!src || !read) return;
    const controller = new AbortController();
    const reader = new FileReader();
    const fail = (error: unknown) => { if (!controller.signal.aborted) failure.current?.(error); };
    reader.onerror = fail;
    reader.onload = () => {
      if (!controller.signal.aborted && typeof reader.result === "string") setImage({ url: src, data: reader.result });
    };
    void read(controller.signal).then(async response => {
      if (!response.ok || !response.headers.get("content-type")?.startsWith("image/")) {
        await response.body?.cancel();
        return fail(response);
      }
      const data = await response.blob();
      if (!controller.signal.aborted) reader.readAsDataURL(data);
    }).catch(fail);
    return () => { controller.abort(); reader.abort(); };
  }, [src]);
  const url = src && previewResource(src) ? image?.url === src ? image.data : undefined : src;
  return <img {...props} alt={alt ?? ""} src={url} onError={() => onFailure?.()} />;
}
