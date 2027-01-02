import { PreviewFrame } from "@/shared/ui/PreviewFrame";
import { PreviewImage } from "@/shared/ui/PreviewImage";
import { lazy, Suspense, useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { isLocalFileReference, parseFilePreviewReference, type FilePreviewSource } from "@talos/sdk-core";
import type { FilePreviewPosition } from "@/shared/store/workspace-window";
import { Download, FileText, Info, RotateCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useBrowserSurface } from "@/features/web-preview/useBrowserSurface";
import { BrowserFrame, BrowserToolbar } from "@/features/web-preview/BrowserToolbar";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import { openResource, openResourceLink } from "@/shared/lib/open-resource";
import { useAppStore } from "@/shared/store/app-store";
import { fileDisplay } from "../file-preview";
import { useFilePreview, usePreviewContent } from "../hooks/useFilePreview";
import { downloadFile } from "../hooks/useFileContent";
import { formatFileSize } from "../file-format";
import { TextPreview } from "./TextPreview";
const PdfPreview = lazy(() => import("./PdfPreview"));

function DocumentImage({ fileId, label, scope, instanceKey, sessionId, nodeId }: { fileId: string; label: string; scope: string; instanceKey: string; sessionId?: string; nodeId?: string }) {
  const { t } = useTranslation("files");
  const preview = useFilePreview({ kind: "file", fileId }, scope, `${instanceKey}:image:${fileId}`, { sessionId, nodeId });
  return preview.error ? <span role="alert">{userVisibleErrorMessage(preview.error, t("preview.loadFailed"))}</span>
    : preview.grant ? <PreviewImage src={preview.grant.api.resourceUrl(preview.grant.descriptor)} alt={label} /> : <span role="status">{t("preview.loading")}</span>;
}
function DocumentScroll({ resourcePath, position, onPositionChange, children }: { resourcePath: string; position?: FilePreviewPosition; onPositionChange?: (position: FilePreviewPosition) => void; children: ReactNode }) {
  const element = useRef<HTMLDivElement>(null);
  const saved = useRef(position);
  useEffect(() => { if (element.current && saved.current?.kind === "markdown" && saved.current.resourcePath === resourcePath) element.current.scrollTop = saved.current.scrollTop; }, [resourcePath]);
  return <div ref={element} className="min-h-0 flex-1 overflow-auto px-6 py-6" onScroll={event => {
    if (!event.currentTarget.closest("[hidden], [inert]")) onPositionChange?.({ kind: "markdown", resourcePath, scrollTop: event.currentTarget.scrollTop });
  }}>{children}</div>;
}
/** One resource view for every shell and source. Document transforms use the same descriptor/read/resource URL contract as source files. */
export function FilePreview({ source, owner = {}, connectionKey, instanceKey, checkoutKey, resolvingCheckout, position, onPositionChange }: { source: FilePreviewSource; owner?: { sessionId?: string; nodeId?: string }; connectionKey: string; instanceKey: string; checkoutKey?: string; resolvingCheckout?: boolean; position?: FilePreviewPosition; onPositionChange?: (position: FilePreviewPosition | undefined) => void }) {
  const { t } = useTranslation("files");
  const preview = useFilePreview(source, connectionKey, instanceKey, owner, checkoutKey, resolvingCheckout);
  const { grant, nodeId } = preview;
  const descriptor = grant?.descriptor;
  const document = descriptor?.document;
  const resourcePath = document?.kind === "pdf" ? document.resourcePath : descriptor?.entryPath;
  const metadata = document?.kind === "pdf" && descriptor ? { ...descriptor.metadata, mimeType: "application/pdf" } : descriptor?.metadata;
  const file = metadata ? { originalFilename: metadata.name, mimeType: metadata.mimeType, sizeBytes: metadata.sizeBytes } : undefined;
  const display = file ? position?.kind === "text" && (position.resourcePath === null || position.resourcePath === resourcePath) ? { kind: "text" as const } : fileDisplay(file) : null;
  const markdown = display?.kind === "markdown";
  const content = usePreviewContent(grant, markdown, resourcePath);
  const [downloadError, setDownloadError] = useState<unknown>();
  const [downloading, setDownloading] = useState(false);
  const error = preview.error ?? (markdown ? content.error : null);
  let text: string | null = "";
  if (content.data) { try { text = new TextDecoder("utf-8", { fatal: true }).decode(content.data); } catch { text = null; } }
  const location = source.kind === "sessionPath" ? source.path : descriptor?.metadata.name ?? source.fileId;
  const resource = source.kind === "file" ? { ...source, nodeId } : { kind: "sessionFile" as const, sessionId: source.sessionId, path: source.path };
  const download = async () => {
    if (!grant || !descriptor) return;
    setDownloadError(undefined); setDownloading(true);
    const path = descriptor.entryPath;
    const downloadMetadata = descriptor.metadata;
    try { downloadFile(await grant.api.content(descriptor, path), downloadMetadata.name, downloadMetadata.mimeType); }
    catch (failure) { setDownloadError(failure); }
    finally { setDownloading(false); }
  };
  const url = grant && descriptor && resourcePath ? grant.api.resourceUrl(descriptor, resourcePath) : undefined;
  const browserUrl = display?.kind === "browser" && display.mimeType !== "application/pdf" ? url : undefined;
  const surface = useBrowserSurface(browserUrl);
  const resolveImageUrl = useCallback((reference: string) => {
    if (!grant || !descriptor || !resourcePath) return reference;
    const path = grant.api.resolvePath(resourcePath, reference);
    return path === undefined ? reference : grant.api.resourceUrl(descriptor, path);
  }, [descriptor, grant, resourcePath]);
  const sessionId = source.kind === "sessionPath" ? source.sessionId : null;
  const sourcePath = source.kind === "sessionPath" ? source.path : undefined;
  const openLink = useCallback(async (reference: string) => {
    if (!isLocalFileReference(reference) || /^file:\/\//i.test(reference)) { await openResourceLink(reference, nodeId); return; }
    const citation = parseFilePreviewReference(reference, { fromPath: sourcePath });
    const path = resourcePath ? citation.path : undefined;
    if (path !== undefined) {
      if (sessionId !== null) await openResource({ kind: "sessionFile", sessionId, path, ...(citation.line ? { position: { kind: "text", resourcePath: null, line: citation.line, encoding: "utf-8" } as const } : {}) });
      else throw new Error("This registered file has no adjacent file source.");
    } else await openResourceLink(reference, nodeId);
  }, [resourcePath, sessionId, sourcePath, nodeId]);
  const imageSessionId = sessionId ?? owner.sessionId;
  const renderFileImage = useCallback((id: string, label: string) => <DocumentImage fileId={id} label={label} scope={connectionKey} instanceKey={instanceKey} sessionId={imageSessionId} nodeId={nodeId} />, [connectionKey, instanceKey, imageSessionId, nodeId]);
  const loading = <p role="status" className="px-6 py-8 text-sm text-muted">{t("preview.loading")}</p>;
  return <section aria-label={t("preview.title")} className="flex h-full min-h-0 flex-col bg-background">
    <BrowserToolbar surface={browserUrl ? surface : undefined} source={{ kind: "file", label: source.kind === "file" ? `${t("pageLabel")} / ${location}` : location, resource, preview: descriptor }} onRefresh={preview.refresh} refreshDisabled={preview.pending || content.isFetching}>
      {file && (fileDisplay(file).kind === "markdown" || file.mimeType === "text/html") && resourcePath && onPositionChange ? <button type="button" className="shrink-0 rounded-lg px-2 py-1 text-xs text-muted hover:bg-hover" onClick={() => {
        if (display?.kind === "text") onPositionChange(file.mimeType === "text/html" ? undefined : { kind: "markdown", resourcePath, scrollTop: 0 });
        else onPositionChange({ kind: "text", resourcePath, line: 1, encoding: "utf-8" });
      }}>{t(display?.kind === "text" ? "preview.rendered" : "preview.source")}</button> : null}
      {source.kind === "file" && <button type="button" className="flex size-8 shrink-0 items-center justify-center rounded-full text-muted hover:bg-hover"
        aria-label={t("details")} title={t("details")}
        onClick={() => useAppStore.getState().openWorkspaceWindow({ kind: "fileDetails", fileId: source.fileId, nodeId })}>
        <Info size={16} aria-hidden />
      </button>}
      <button aria-label={t("preview.download")} title={`${t("preview.download")}: ${file?.originalFilename ?? location}`} disabled={!file || !!error || downloading} onClick={() => void download()} type="button" className="flex size-8 shrink-0 items-center justify-center rounded-full text-muted hover:bg-hover focus-visible:ring-2 focus-visible:ring-brand/40 disabled:opacity-35"><Download aria-hidden="true" size={15} /></button>
    </BrowserToolbar>
    {downloadError ? <p role="alert" className="px-5 py-2 text-xs text-danger">{userVisibleErrorMessage(downloadError, t("preview.downloadFailed"))}</p> : null}
    {error ? <div className="m-5 rounded-xl border border-danger/25 bg-danger/5 p-4">
      <p role="alert" className="text-sm text-danger">{userVisibleErrorMessage(error, t("preview.loadFailed"))}</p>
      <button type="button" onClick={preview.refresh} className="mt-3 inline-flex items-center gap-2 rounded-lg border border-border px-3 py-1.5 text-xs focus-visible:ring-2 focus-visible:ring-brand/40"><RotateCw aria-hidden="true" size={13} />{t("preview.retry")}</button>
    </div> : preview.pending || (markdown && content.isPending) ? loading
      : document?.kind === "unavailable" || display?.kind === "unsupported" ? <div className="flex flex-1 flex-col items-center justify-center gap-3 p-8 text-center"><FileText aria-hidden="true" size={32} className="text-muted" /><h1 className="max-w-full break-all text-base font-medium">{file?.originalFilename}</h1><p className="text-xs text-muted">{file?.mimeType} · {file ? formatFileSize(file.sizeBytes) : ""}</p><p role="status" className="max-w-xs text-sm text-muted">{t(document?.kind === "unavailable" ? `preview.document.${document.reason}` : "preview.unsupported")}</p><button type="button" disabled={downloading} onClick={() => void download()} className="mt-2 inline-flex items-center gap-2 rounded-lg border border-border bg-card px-3 py-2 text-sm hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand disabled:opacity-35"><Download aria-hidden="true" size={15} />{t("preview.downloadOriginal")}</button></div>
      : display?.kind === "text" && grant && descriptor && resourcePath ? <TextPreview key={`${descriptor.previewId}:${resourcePath}`} grant={grant} resourcePath={resourcePath} position={position} onPositionChange={onPositionChange} />
      : display?.kind === "browser" && display.mimeType === "application/pdf" && url && resourcePath ? <Suspense fallback={loading}><PdfPreview key={`${descriptor?.previewId}:${resourcePath}`} url={url} resourcePath={resourcePath} position={position} onPositionChange={onPositionChange} onOpenLink={openLink} /></Suspense>
      : display?.kind === "browser" ? url ? <PreviewFrame url={url} mimeType={display.mimeType} title={file?.originalFilename ?? t("preview.title")}>
        <BrowserFrame key={surface.native ? "native" : url} surface={surface} url={url} title={file?.originalFilename ?? t("preview.title")} />
      </PreviewFrame> : loading
      : text === null && grant && descriptor && resourcePath ? <TextPreview key={`${descriptor.previewId}:${resourcePath}`} grant={grant} resourcePath={resourcePath} position={position} onPositionChange={onPositionChange} />
      : <DocumentScroll key={`${descriptor?.previewId}:${resourcePath}`} resourcePath={resourcePath ?? ""} position={position} onPositionChange={onPositionChange}>{!text?.trim() ? <p className="text-sm text-muted">{t("preview.empty")}</p> : <MarkdownRenderer className="markdown-body prose prose-sm max-w-none break-words" text={text ?? ""} onOpenLink={openLink} resolveImageUrl={resolveImageUrl} renderFileImage={renderFileImage} interactiveCodeReferences={sessionId !== null} />}</DocumentScroll>}
  </section>;
}
