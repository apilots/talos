import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { previewResource } from "@/shared/api/preview-resources";
import { PreviewImage } from "./PreviewImage";
import { previewHtml } from "@/shared/api/preview-html";

function ScopedHtml({ url, root, title }: { url: string; root: string; title: string }) {
  const { t } = useTranslation("files");
  const [content, setContent] = useState<string | null>();
  useEffect(() => {
    const controller = new AbortController();
    void previewHtml(url, root, controller.signal).then(
      value => { if (!controller.signal.aborted) setContent(value); },
      () => { if (!controller.signal.aborted) setContent(null); },
    );
    return () => controller.abort();
  }, [root, url]);
  if (content === null) return <p role="alert">{t("preview.loadFailed")}</p>;
  if (content === undefined) return <p role="status">{t("preview.loading")}</p>;
  return <iframe className="min-h-0 flex-1 border-0 bg-white" sandbox="" title={title} referrerPolicy="no-referrer" srcDoc={content} />;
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
