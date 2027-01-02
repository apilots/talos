import { usePreviewImageRecovery } from "@/shared/ui/usePreviewImageRecovery";
import { lazy, Suspense, useEffect, useId, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import { CodeXml, FileSpreadsheet, FileText, Image, Film } from "lucide-react";
import type { FileInfo } from "@talos/sdk-browser";
import { useConnectionKey } from "@/features/chat/hooks/chat-query-keys";
import { useTranslation } from "react-i18next";
import { classifyFile, getFileExtension, formatFileSize } from "@/features/files/file-format";
import { fileDisplay } from "@/features/files/file-preview";
import { useFilePreview, usePreviewContent } from "@/features/files/hooks/useFilePreview";
import { ImageCover } from "./ImageCover";
import type { Owner } from "./collection";

const PdfCover = lazy(() => import("@/features/files/components/PdfPreview").then(m => ({ default: m.PdfCover })));
const glyphs = { document: FileText, image: Image, data: FileSpreadsheet, code: CodeXml, media: Film, all: FileText };

export function FileGlyph({ file }: { file: FileInfo }) {
  const Icon = glyphs[classifyFile(file)];
  return <Icon size={17} aria-hidden className="shrink-0" />;
}

export function FileSummary({ file, timestamp }: { file: FileInfo; timestamp: number }) {
  const { i18n } = useTranslation("files");
  const time = new Date(timestamp * 1000).toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" });
  return <>
    <span className="truncate">{getFileExtension(file.originalFilename).toUpperCase()}</span>
    <span>{formatFileSize(file.sizeBytes)}</span>
    <span>{time}</span>
  </>;
}

type Props = { file: FileInfo; owner: Owner };

// Use an image-only document for a static HTML cover. No live frame, scripts or remote subresources.
function htmlImage(text: string) {
  const template = document.createElement("template");
  template.innerHTML = text;
  template.content.querySelectorAll("script,iframe,object,embed,meta,link,base").forEach(node => node.remove());
  const body = new XMLSerializer().serializeToString(template.content);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="800" height="426"><foreignObject width="100%" height="100%"><div xmlns="http://www.w3.org/1999/xhtml">${body}</div></foreignObject></svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function CoverContent({ file, owner }: Props) {
  const [failed, setFailed] = useState(false);
  const scope = useConnectionKey();
  const instance = useId();
  const { grant, refresh } = useFilePreview({ kind: "file", fileId: file.fileId }, scope, instance, owner);
  const imageFailed = usePreviewImageRecovery(refresh, () => setFailed(true));
  const display = fileDisplay(file);
  const html = display.kind === "browser" && display.mimeType === "text/html";
  const text = usePreviewContent(grant, html || display.kind === "markdown" || display.kind === "text");
  const fallback = <FileGlyph file={file} />;
  if (!grant || failed) return fallback;
  const url = grant.api.resourceUrl(grant.descriptor);
  if (display.kind === "browser" && display.mimeType === "application/pdf") {
    return <Suspense fallback={fallback}><PdfCover url={url} fallback={fallback} /></Suspense>;
  }
  if (display.kind === "browser" && display.mimeType.startsWith("image/")) {
    return <ImageCover key={grant.key} url={url} fallback={fallback} onFailure={imageFailed} />;
  }
  if (!text.data) return fallback;
  const excerpt = new TextDecoder().decode(text.data);
  if (html) return <img src={htmlImage(excerpt)} alt="" onError={() => setFailed(true)} />;
  if (display.kind === "markdown") {
    const short = excerpt.trim().length < 90 && !excerpt.includes("\n##");
    return <div className="artifact-paper" data-short={short}>
      {short && <small>Markdown</small>}
      <ReactMarkdown skipHtml unwrapDisallowed allowedElements={["h1", "h2", "h3", "p", "strong", "em", "code", "li"]}>
        {excerpt.slice(0, 700)}
      </ReactMarkdown>
    </div>;
  }
  return <pre>{excerpt.slice(0, 500)}</pre>;
}

export function Thumbnail({ file, owner }: Props) {
  const root = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(false);
  const display = fileDisplay(file);
  const eligible = (display.kind === "browser" && (display.mimeType.startsWith("image/") || display.mimeType === "application/pdf"))
    ? file.sizeBytes <= 16 * 1024 * 1024
    : file.sizeBytes <= 256 * 1024 && (display.kind === "text" || display.kind === "markdown" || (display.kind === "browser" && display.mimeType === "text/html"));
  useEffect(() => {
    if (!eligible || !root.current || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting));
    observer.observe(root.current);
    return () => observer.disconnect();
  }, [eligible]);
  return <div className="artifact-thumb" ref={root} aria-hidden>
    {visible && eligible ? <CoverContent key={file.fileId} file={file} owner={owner} /> : <FileGlyph file={file} />}
  </div>;
}
