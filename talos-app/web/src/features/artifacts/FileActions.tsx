import { useRef, useState } from "react";
import { ArrowUpRight, Download, Ellipsis, Eye, Info, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import type { FileInfo } from "@talos/sdk-browser";
import { sessionPath } from "@/shared/api/session-route";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { openResource } from "@/shared/lib/open-resource";
import { useAppStore } from "@/shared/store/app-store";
import { Button } from "@/shared/ui/Button";
import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogTitle } from "@/shared/ui/Dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/shared/ui/DropdownMenu";
import type { Item, Owner } from "./collection";
import type { useFileActions } from "./useFileActions";

export function previewFile(file: FileInfo, owner: Owner) {
  void openResource({ kind: "file", fileId: file.fileId, nodeId: owner.nodeId });
}

type Actions = ReturnType<typeof useFileActions>;
export function DeleteFile({ file, remove, open, onOpenChange, container }: {
  file: FileInfo; remove: Actions["remove"]; open: boolean; onOpenChange: (value: boolean) => void; container?: HTMLElement | null;
}) {
  const { t } = useTranslation("files");
  return <AlertDialog open={open} onOpenChange={onOpenChange}>
    <AlertDialogContent className="max-w-[400px]" container={container}>
      <AlertDialogTitle className="text-lg font-semibold">{t("confirm")}</AlertDialogTitle>
      <AlertDialogDescription className="my-4 break-words text-sm text-muted">{t("deleteConfirm", { filename: file.originalFilename })}</AlertDialogDescription>
      {remove.variables === file.fileId && remove.error && <p role="alert" className="mb-3 text-sm text-danger">{userVisibleErrorMessage(remove.error, t("deleteError"))}</p>}
      <div className="flex justify-end gap-2">
        <AlertDialogCancel asChild><Button variant="secondary">{t("cancel")}</Button></AlertDialogCancel>
        <Button variant="danger" disabled={remove.isPending} onClick={() => remove.mutate(file.fileId, { onSuccess: () => onOpenChange(false) })}>
          {t(remove.isPending ? "deleting" : "delete")}
        </Button>
      </div>
    </AlertDialogContent>
  </AlertDialog>;
}

export function ItemActions({ item: { file, entry }, owner, compact, remove, download }: { item: Item; owner: Owner; compact: boolean } & Pick<Actions, "download" | "remove">) {
  const { t } = useTranslation("files");
  const navigate = useNavigate();
  const trigger = useRef<HTMLButtonElement>(null);
  const [container, setContainer] = useState<HTMLElement | null>(null);
  const [confirm, setConfirm] = useState(false);

  const sessionId = entry?.origin.sessionId;
  const more = t("actions", { name: file.originalFilename });
  return <><div className="artifact-actions">
    {compact && <Button type="button" variant="ghost" className="size-8 shrink-0 p-0" aria-label={t("preview.download")} title={t("preview.download")}
      onClick={() => download.mutate(file.fileId)} disabled={download.isPending}><Download size={16} /></Button>}
    <DropdownMenu onOpenChange={open => { if (open) setContainer(trigger.current?.closest("dialog") ?? null); }}>
      <DropdownMenuTrigger asChild><Button ref={trigger} variant="ghost" className="size-8 shrink-0 p-0" aria-label={more} title={more}><Ellipsis size={18} /></Button></DropdownMenuTrigger>
      <DropdownMenuContent align="end" container={container}>
        <DropdownMenuItem onSelect={() => previewFile(file, owner)}><Eye size={16} />{t("preview.open")}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => useAppStore.getState().openWorkspaceWindow({ kind: "fileDetails", fileId: file.fileId, nodeId: owner.nodeId })}><Info size={16} />{t("details")}</DropdownMenuItem>
        <DropdownMenuItem onSelect={() => download.mutate(file.fileId)} disabled={download.isPending}><Download size={16} />{t("preview.download")}</DropdownMenuItem>
        {sessionId && <DropdownMenuItem onSelect={() => void navigate(sessionPath(sessionId, owner.nodeId))}><ArrowUpRight size={16} />{t("openSession")}</DropdownMenuItem>}
        <DropdownMenuSeparator className="my-1 border-t border-divider" />
        <DropdownMenuItem className="text-danger" onSelect={() => setConfirm(true)}><Trash2 size={16} />{t("delete")}</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
    <DeleteFile file={file} remove={remove} open={confirm} onOpenChange={setConfirm} container={container} />
  </div>
    {download.variables === file.fileId && download.error && <span role="alert" className="text-xs text-danger">{userVisibleErrorMessage(download.error, t("preview.downloadFailed"))}</span>}
  </>;
}
