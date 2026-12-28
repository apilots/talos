import { useQueryClient } from "@tanstack/react-query";
import { sessionComputer } from "@/shared/api/computer-queries";
import { useRef, useState } from "react";
import { ArrowUpRight, Download, Eye, Pencil, Trash2 } from "lucide-react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useFileMetadata } from "@/features/files/hooks/useFileMetadata";
import { parseFileMetadataInput } from "@/features/files/file-format";
import { sessionPath } from "@/shared/api/session-route";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { Input, Textarea } from "@/shared/ui/Input";
import { libraryPath, type Owner, useCollection, useOriginLabels } from "./collection";
import { DeleteFile, previewFile } from "./FileActions";
import { FileSummary, Thumbnail } from "./Thumbnail";
import { useFileActions } from "./useFileActions";

type Props = Owner & { scope: string; fileId: string; active?: boolean };

export function FileDetails(props: Props) {
  const { t } = useTranslation("files");
  const cache = useQueryClient();
  const { scope, sessionId } = props;
  const nodeId = props.nodeId ?? (sessionId ? sessionComputer(cache, scope, sessionId) : undefined);
  if (sessionId && !nodeId) return <p role="alert" className="p-6 text-sm text-muted">{t("missingComputer")}</p>;
  return <FileDetailsContent {...props} nodeId={nodeId} />;
}

function FileDetailsContent({ scope, fileId, active = true, ...owner }: Props) {
  const { t, i18n } = useTranslation("files");
  const { nodeId } = owner;
  const query = useFileMetadata(scope, fileId, owner);
  const publication = useCollection({ nodeId, fileId }, "artifacts", active && query.isSuccess);
  const entry = publication.rows.find(row => row.file?.fileId === fileId)?.entry;
  const { sessionName, projectName } = useOriginLabels(nodeId, active && !!entry);
  const { update, remove, download } = useFileActions(owner);
  const [confirm, setConfirm] = useState(false);
  const [draft, setDraft] = useState<{ tags: string; metadata: string }>();
  const root = useRef<HTMLDivElement>(null);
  const metadata = draft && parseFileMetadataInput(draft.metadata);
  if (query.isError) return <p role="alert" className="p-6 text-sm text-danger">{userVisibleErrorMessage(query.error, t("loadingError"))}</p>;
  const file = query.data;
  if (!file) return <p role="status" className="p-6 text-sm text-muted">{t("loading")}</p>;
  const session = entry?.origin.sessionId;
  const projectId = entry?.origin.projectId;
  const date = new Date((entry?.createdAt ?? file.createdAt) * 1000);
  return <div ref={root} className="artifact-details">
    <button className="block w-full" aria-label={file.originalFilename} onClick={() => previewFile(file, owner)}>
      <Thumbnail file={file} owner={owner} />
    </button>
    <h2 className="mt-4 break-all text-lg font-semibold">{file.originalFilename}</h2>
    <p className="artifact-meta mt-1 text-xs text-muted"><FileSummary file={file} timestamp={entry?.createdAt ?? file.createdAt} /></p>
    <div className="mt-5 flex flex-wrap gap-3">
      <Button onClick={() => previewFile(file, owner)}><Eye size={16} />{t("preview.open")}</Button>
      <Button variant="secondary" disabled={download.isPending} onClick={() => download.mutate(fileId)}><Download size={16} />{t("preview.download")}</Button>
    </div>
    {download.error && <p role="alert" className="mt-2 text-danger">{userVisibleErrorMessage(download.error, t("preview.downloadFailed"))}</p>}
    <dl className="my-5 border-y border-divider py-5">
      <dt>{t("source")}</dt><dd>{t(entry ? "published" : "unknown")}</dd>
      {entry && <>
        <dt>{t("project")}</dt>
        <dd>{entry.projectState === "linked" && projectId
          ? <Link to={libraryPath({ nodeId, projectId })}>{projectName(entry)}<ArrowUpRight size={14} /></Link>
          : projectName(entry)}</dd>
        {session && <><dt>{t("session")}</dt><dd><Link to={sessionPath(session, nodeId)}>{sessionName(session)}<ArrowUpRight size={14} /></Link></dd></>}
        <dt>{t("version")}</dt><dd>v{entry.revision}</dd>
        <dt>{t("savedAt")}</dt><dd>{date.toLocaleString(i18n.language, { dateStyle: "medium", timeStyle: "short" })}</dd>
      </>}
    </dl>
    <div className="mb-4 flex h-8 items-center justify-between">
      <h3 className="font-semibold">{t("info")}</h3>
      {!draft && <Button variant="ghost" title={t("edit")} aria-label={t("edit")} className="size-8 p-0"
        onClick={() => { update.reset(); setDraft({ tags: file.tags.join(", "), metadata: JSON.stringify(file.metadata, null, 2) }); }}><Pencil size={16} /></Button>}
    </div>
    {draft ? <form className="grid gap-4" onSubmit={e => {
      e.preventDefault();
      if (!metadata) return;
      const tags = [...new Set(draft.tags.split(",").map(tag => tag.trim()).filter(Boolean))];
      update.mutate({ fileId, tags, metadata }, { onSuccess: () => setDraft(undefined) });
    }}>
      <label>{t("tags")}<Input className="mt-2" placeholder={t("tagsPlaceholder")} value={draft.tags} onChange={e => setDraft({ ...draft, tags: e.target.value })} /></label>
      <label>{t("metadata")}<Textarea className="mt-2 font-mono" rows={5} placeholder={t("metadataPlaceholder")} value={draft.metadata} onChange={e => setDraft({ ...draft, metadata: e.target.value })} /></label>
      {!metadata && <p role="alert" className="text-danger">{t("metadataInvalid")}</p>}
      {update.error && <p role="alert" className="text-danger">{userVisibleErrorMessage(update.error, t("saveError"))}</p>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="secondary" disabled={update.isPending} onClick={() => setDraft(undefined)}>{t("cancel")}</Button>
        <Button disabled={update.isPending || !metadata}>{t(update.isPending ? "saving" : "saveChanges")}</Button>
      </div>
    </form> : <dl>
      <dt>{t("tags")}</dt><dd className="flex flex-wrap gap-1">{file.tags.length ? file.tags.map(tag => <span key={tag} className="rounded-md bg-hover px-2 py-0.5 text-xs">{tag}</span>) : "—"}</dd>
      <dt>{t("metadata")}</dt><dd>{Object.keys(file.metadata).length ? JSON.stringify(file.metadata) : "—"}</dd>
    </dl>}
    <div className="mt-5 border-t border-divider pt-4">
      <Button variant="ghost" className="px-2 text-danger" disabled={update.isPending} onClick={() => setConfirm(true)}><Trash2 size={16} />{t("delete")}</Button>
    </div>
    <DeleteFile file={file} remove={remove} open={confirm} onOpenChange={setConfirm} container={root.current?.closest("dialog")} />
  </div>;
}
