import { useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { previewResource } from "@/shared/api/preview-resources";
import { PreviewImage } from "./PreviewImage";
import { previewHtml } from "@/shared/api/preview-html";

function ScopedHtml({ url, root, title }: { url: string; root: string; title: string }) {
  const { t } = useTranslation("files");
  const frame = useRef<HTMLIFrameElement>(null);
  const [documentUrl, setDocumentUrl] = useState(url);
  const [content, setContent] = useState<Awaited<ReturnType<typeof previewHtml>> | null>();
  useEffect(() => {
    const controller = new AbortController();
    setContent(undefined);
    void previewHtml(documentUrl, root, controller.signal).then(
      value => { if (!controller.signal.aborted) setContent(value); },
      () => { if (!controller.signal.aborted) setContent(null); },
    );
    return () => controller.abort();
  }, [root, documentUrl]);
  useEffect(() => {
    if (!content) return;
    const onMessage = (event: MessageEvent) => {
      if (event.source !== frame.current?.contentWindow || event.origin !== "null") return;
      const message = event.data as { type?: unknown; page?: unknown; index?: unknown } | null;
      if (!message || message.type !== "talos-preview-link" || message.page !== content.pageId ||
          typeof message.index !== "number" || !Number.isSafeInteger(message.index) || message.index < 0) return;
      const target = content.links[message.index];
      if (!target || target === documentUrl || previewResource(target)?.root !== root) return;
      setContent(undefined);
      setDocumentUrl(target);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [content, documentUrl, root]);
  if (content === null) return <p role="alert">{t("preview.loadFailed")}</p>;
  if (content === undefined) return <p role="status">{t("preview.loading")}</p>;
  return <iframe key={content.pageId} ref={frame} className="min-h-0 flex-1 border-0 bg-white" sandbox={content.interactive ? "allow-scripts" : ""} title={title} referrerPolicy="no-referrer" srcDoc={content.html} />;
}

/** Choose a renderer for a prepared resource without exposing its transport to callers. */
export function PreviewFrame({ url, mimeType, title, children }: {
  url: string; mimeType: string; title: string; children: ReactNode;
}) {
  const resource = previewResource(url);
  if (!resource) return children;
  if (mimeType === "text/html") return <ScopedHtml key={url} url={url} root={resource.root} title={title} />;
  if (mimeType.startsWith("image/")) return <PreviewImage className="min-h-0 flex-1 object-contain" src={url} alt={title} />;
  return <iframe className="min-h-0 flex-1 border-0 bg-white" sandbox="allow-same-origin" title={title} referrerPolicy="no-referrer" src={url} />;
}
