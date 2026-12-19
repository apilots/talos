import { useRef, useState } from "react";
import { Upload, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";
import { Button } from "@/shared/ui/Button";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentAvatar } from "./AgentAvatar";
import { avatarColors, avatarShapes, defaultAgentAvatar, type AgentAvatarValue } from "./avatar-options";

export function AgentAvatarEditor({ value, nodeId, onSave, onClose }: { value: AgentAvatarValue; nodeId?: string; onSave: (avatar: AgentAvatarValue) => void; onClose: () => void }) {
  const { t } = useTranslation("agents");
  const restoreFocus = useDialogFocusReturn();
  const [avatar, setAvatar] = useState(value);
  const [tab, setTab] = useState<"shape" | "upload">(value.type === "image" ? "upload" : "shape");
  const [uploading, setUploading] = useState(false);
  const [error, setError] = useState<string>();
  const [failure, setFailure] = useState<unknown>();
  const input = useRef<HTMLInputElement>(null);
  const shapeAvatar = avatar.type === "preset" ? avatar : defaultAgentAvatar;
  async function readImage(file?: File) {
    if (!file) return;
    if (!nodeId) { setError(t("chooseComputerForUpload")); return; }
    if (!["image/png", "image/jpeg", "image/webp"].includes(file.type)) { setError(t("invalidImage")); return; }
    if (file.size > 2 * 1024 * 1024) { setError(t("imageTooLarge")); return; }
    setUploading(true);
    setFailure(undefined);
    try {
      const client = await getTalosClient({ service: "files", nodeId });
      const result = await client.files.upload({ filename: file.name, scope: { type: "personal" }, tags: [], metadata: {} }, file);
      setAvatar({ type: "image", fileId: result.file.fileId });
      setError(undefined);
    } catch (failure) { setFailure(failure); }
    finally { setUploading(false); }
  }
  return <Dialog open onOpenChange={open => { if (!open) onClose(); }}><DialogContent aria-describedby={undefined} className="agent-avatar-dialog max-w-[450px]" onCloseAutoFocus={restoreFocus}>
    <div className="flex items-center justify-between"><DialogTitle className="text-[23px] font-semibold leading-tight">{t("avatar")}</DialogTitle><button aria-label={t("close")} className="agent-control" onClick={onClose} type="button"><X aria-hidden size={18} /></button></div>
    <DialogDescription className="sr-only">{t("chooseAvatar")}</DialogDescription>
    <div className="agent-avatar-tabs" role="tablist" aria-label={t("avatar")}>{(["shape", "generate", "upload"] as const).map(item => item === "generate" ? <button aria-disabled="true" aria-selected="false" disabled key={item} role="tab" tabIndex={-1} title={t("unavailable")} type="button">{t(item)}</button> : <button aria-controls={`avatar-panel-${item}`} aria-selected={tab === item} id={`avatar-tab-${item}`} key={item} onClick={() => setTab(item)} onKeyDown={event => { if (event.key === "ArrowRight" || event.key === "ArrowLeft" || event.key === "Home" || event.key === "End") { event.preventDefault(); const next = event.key === "Home" ? "shape" : event.key === "End" ? "upload" : tab === "shape" ? "upload" : "shape"; setTab(next); document.getElementById(`avatar-tab-${next}`)?.focus(); } }} role="tab" tabIndex={tab === item ? 0 : -1} type="button">{t(item)}</button>)}</div>
    <div className="flex justify-center pb-[26px] pt-3"><AgentAvatar avatar={avatar} className="!size-[104px]" nodeId={nodeId} /></div>
    {tab === "shape" ? <div aria-labelledby="avatar-tab-shape" id="avatar-panel-shape" role="tabpanel">
      <div className="grid grid-cols-5 gap-2">{avatarShapes.map(shape => <button aria-label={shape.name} aria-pressed={avatar.type === "preset" && avatar.shape === shape.id} className="flex h-[54px] items-center justify-center rounded-xl border border-transparent hover:bg-hover aria-pressed:border-selectedBorder aria-pressed:bg-selected focus-visible:outline focus-visible:outline-brand" key={shape.id} onClick={() => setAvatar({ ...shapeAvatar, type: "preset", shape: shape.id })} type="button"><AgentAvatar avatar={{ ...shapeAvatar, type: "preset", shape: shape.id }} className="!size-[38px]" /></button>)}</div>
      <div aria-label={t("avatarColor")} className="mt-[25px] grid grid-cols-[repeat(6,32px)] justify-center gap-[9px]" role="group">{avatarColors.map(color => <button aria-label={color} aria-pressed={avatar.type === "preset" && avatar.color === color} className="flex size-8 items-center justify-center rounded-full border border-transparent aria-pressed:border-selectedBorder focus-visible:outline focus-visible:outline-brand" key={color} onClick={() => setAvatar({ ...shapeAvatar, type: "preset", color })} type="button"><span className="agent-avatar !size-6 rounded-full bg-[var(--avatar-fill)]" data-tone={color} /></button>)}</div>
    </div> : <div aria-labelledby="avatar-tab-upload" id="avatar-panel-upload" role="tabpanel">
      <button className="flex w-full flex-col items-center gap-2 rounded-xl border border-dashed border-border px-4 py-7 text-sm hover:bg-hover focus-visible:outline focus-visible:outline-brand disabled:opacity-50" disabled={!nodeId || uploading} onClick={() => input.current?.click()} onDragOver={event => event.preventDefault()} onDrop={event => { event.preventDefault(); void readImage(event.dataTransfer.files[0]); }} type="button"><Upload aria-hidden className="mb-1 text-muted" size={22} /><span>{uploading ? t("loading") : t("uploadImage")}</span><span className="text-xs text-muted">{t("imageFormats")}</span></button>
      {!nodeId ? <p className="mt-3 text-xs text-muted">{t("chooseComputerForUpload")}</p> : null}
      <input accept="image/png,image/jpeg,image/webp" aria-label={t("uploadImage")} className="sr-only" onChange={event => { void readImage(event.target.files?.[0]); event.target.value = ""; }} ref={input} tabIndex={-1} type="file" />
    </div>}
    {error ? <p className="mt-3 text-sm text-danger" role="alert">{error}</p> : null}
    {failure ? <p className="mt-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(failure, t("imageReadFailed"))}</p> : null}
    <div className="mt-6 flex justify-end gap-2"><Button onClick={onClose} variant="ghost">{t("cancel")}</Button><Button disabled={uploading} onClick={() => onSave(avatar)}>{t("done")}</Button></div>
  </DialogContent></Dialog>;
}
