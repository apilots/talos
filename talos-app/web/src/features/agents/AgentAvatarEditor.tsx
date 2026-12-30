import { useRef, useState } from "react";
import { Check, Upload, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";
import { Button } from "@/shared/ui/Button";
import { useDialogFocusReturn } from "@/shared/ui/useDialogFocusReturn";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { avatarFaces, avatarGestures, type AvatarPreview } from "./avatar-motion";
import { activityStatuses, type AgentActivityStatus } from "./agent-status";
import { AgentAvatar } from "./AgentAvatar";
import {
  isCharacter, characterShapes, avatarMaterials, avatarPalette, featuredAvatars,
  avatarColors, avatarShapes, defaultAgentAvatar, type AgentAvatarValue, type CharacterShape, type Preset,
} from "./avatar-options";

const tabs = ["shape", "character", "upload"] as const;
type Preview = AvatarPreview & { status?: AgentActivityStatus };

function PreviewControls({ preview, onPreview }: { preview: Preview; onPreview: (next: Preview) => void }) {
  const { t } = useTranslation("agents");
  const [mode, setMode] = useState<"states" | "faces" | "gestures">("states");
  const selected = preview.face ?? preview.gesture ?? preview.status ?? "idle";
  function choice(key: string, name: string, next: Preview) {
    return <button key={key} type="button" aria-pressed={selected === key}
      className="grow basis-[15%] rounded-lg py-1.5 text-xs text-muted hover:text-ink aria-pressed:bg-card aria-pressed:text-ink aria-pressed:shadow-sm"
      onClick={() => onPreview(next)}>{name}</button>;
  }
  return <div className="mb-3" role="group" aria-label={t("previewExpression")}>
    <div className="mb-2 flex items-center gap-4">
      {(["states", "faces", "gestures"] as const).map(item =>
        <button key={item} type="button" className="border-b-2 border-transparent pb-1 text-[13px] text-muted aria-pressed:border-ink aria-pressed:text-ink"
          aria-pressed={item === mode} onClick={() => { setMode(item); onPreview(item === "faces" ? { face: "natural" } : {}); }}>
          {t(`previewModes.${item}`)}
        </button>)}
    </div>
    <div className={`gap-1 rounded-xl bg-hover p-1 ${mode === "states" ? "flex flex-wrap" : "grid grid-cols-5"}`}>
      {mode === "states" && activityStatuses.map(status => choice(status, t(`expressions.${status}`), { status }))}
      {mode === "faces" && avatarFaces.map(face => choice(face, t(`expressions.${face}`), { face }))}
      {mode === "gestures" && avatarGestures.map(gesture => choice(gesture, t(`expressions.${gesture}`), { gesture }))}
    </div>
    <p className="mt-3 text-xs text-muted">{t("previewHint")}</p>
  </div>;
}

function characterAvatar(shape: CharacterShape): Preset {
  return { type: "preset", shape, color: "ink" };
}

function CharacterPanel({ selected, onSelect, preview }: {
  selected: CharacterShape;
  onSelect: (shape: CharacterShape) => void;
  preview?: Preview;
}) {
  const { t } = useTranslation("agents");
  return <div aria-labelledby="avatar-tab-character" id="avatar-panel-character" role="tabpanel">
    <div className="grid grid-cols-5 gap-1 sm:gap-2">
      {characterShapes.map(shape => <button type="button" key={shape} aria-label={t(shape)} title={t(shape)}
        className="agent-avatar-choice relative min-w-0 gap-1 py-2 text-[11px] font-medium sm:text-xs"
        aria-pressed={selected === shape} onClick={() => onSelect(shape)}>
        {selected === shape ? <span className="absolute right-0.5 top-0.5 z-10 grid size-3.5 place-items-center rounded-full bg-ink text-card">
          <Check aria-hidden size={10} strokeWidth={3} />
        </span> : null}
        <AgentAvatar avatar={characterAvatar(shape)} preview={preview} status={preview?.status} className="!size-[min(12vw,56px)]" />
        <span className="max-w-full truncate">{t(shape)}</span>
      </button>)}
    </div>
  </div>;
}

export function AgentAvatarEditor({ value, nodeId, onSave, onClose }: { value: AgentAvatarValue; nodeId?: string; onSave: (avatar: AgentAvatarValue) => void; onClose: () => void }) {
  const { t } = useTranslation("agents");
  const restoreFocus = useDialogFocusReturn();
  const initial = value.type === "preset" ? value : undefined;
  const [tab, setTab] = useState<typeof tabs[number]>(
    value.type === "image" ? "upload" : isCharacter(value.shape) ? "character" : "shape",
  );
  const [shapeAvatar, setShapeAvatar] = useState<Preset>(initial && !isCharacter(initial.shape) ? initial : defaultAgentAvatar);
  const [character, setCharacter] = useState<CharacterShape>(initial && isCharacter(initial.shape) ? initial.shape : characterShapes[0]);
  const [image, setImage] = useState(value.type === "image" ? value : undefined);
  const avatar = tab === "character" ? characterAvatar(character) : tab === "shape" ? shapeAvatar : image;
  const [preview, setPreview] = useState<Preview>();
  const [uploading, setUploading] = useState(false);
  const [error, setError] = useState<string>();
  const [failure, setFailure] = useState<unknown>();
  const input = useRef<HTMLInputElement>(null);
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
      setImage({ type: "image", fileId: result.file.fileId });
      setError(undefined);
    } catch (failure) { setFailure(failure); }
    finally { setUploading(false); }
  }
  return <Dialog open onOpenChange={open => { if (!open) onClose(); }}><DialogContent aria-describedby={undefined} className="agent-avatar-dialog max-w-[464px] max-[360px]:px-4" onCloseAutoFocus={restoreFocus}>
    <div className="flex items-center justify-between"><DialogTitle className="text-[23px] font-semibold leading-tight">{t("avatar")}</DialogTitle><button aria-label={t("close")} className="agent-control" onClick={onClose} type="button"><X aria-hidden size={18} /></button></div>
    <DialogDescription className="sr-only">{t("chooseAvatar")}</DialogDescription>
    <div className="agent-avatar-tabs" role="tablist" aria-label={t("avatar")}>
      {tabs.map((item, index) => <button aria-controls={`avatar-panel-${item}`} aria-selected={tab === item}
        id={`avatar-tab-${item}`} key={item} onClick={() => { setTab(item); setPreview(undefined); }} role="tab" tabIndex={tab === item ? 0 : -1}
        type="button" onKeyDown={event => {
          const next = event.key === "Home" ? tabs[0] : event.key === "End" ? tabs[tabs.length - 1]
            : event.key === "ArrowRight" ? tabs[(index + 1) % tabs.length]
            : event.key === "ArrowLeft" ? tabs[(index + tabs.length - 1) % tabs.length] : undefined;
          if (!next) return;
          event.preventDefault();
          setTab(next);
          setPreview(undefined);
          document.getElementById(`avatar-tab-${next}`)?.focus();
        }}>{t(item)}</button>)}
    </div>
    {avatar ? <div className="relative flex items-center justify-center py-2">
      <AgentAvatar avatar={avatar} interactive="preview" className={tab === "character" ? "!size-28 sm:!size-32" : "!size-24"}
        nodeId={nodeId} preview={preview} status={preview?.status} />
      {tab !== "upload" ? <button type="button" aria-expanded={!!preview}
        className="absolute right-0 max-w-[30%] rounded-lg bg-hover px-2 py-2 text-xs hover:bg-selected sm:px-3"
        onClick={() => setPreview(preview ? undefined : {})}>
        {preview ? t("hidePreview") : t("previewExpression")}
      </button> : null}
    </div> : null}
    {preview ? <PreviewControls preview={preview} onPreview={setPreview} /> : null}
    {tab === "shape" ? <div aria-labelledby="avatar-tab-shape" id="avatar-panel-shape" role="tabpanel">
      <div aria-label={t("featuredAvatars")} className="grid grid-cols-5 gap-1" role="group">
        {featuredAvatars.map(item => <button aria-label={t("avatarPreset", { shape: item.shape })}
          aria-pressed={shapeAvatar.shape === item.shape && shapeAvatar.color === item.color && (shapeAvatar.material ?? "flat") === item.material}
          className="agent-avatar-choice" key={item.shape} onClick={() => setShapeAvatar({ type: "preset", ...item })} type="button">
          <AgentAvatar thumbnail avatar={{ type: "preset", ...item }} className="!size-7 sm:!size-9" />
        </button>)}
      </div>
      <div aria-label={t("material")} className="my-3 grid grid-cols-5 gap-1 rounded-xl bg-hover p-1" role="group">
        {avatarMaterials.map(material => <button aria-pressed={(shapeAvatar.material ?? "flat") === material}
          className="rounded-lg py-2 text-xs text-muted aria-pressed:bg-card aria-pressed:text-ink aria-pressed:shadow-sm"
          key={material} onClick={() => setShapeAvatar({ ...shapeAvatar, material })} type="button">{t(`materials.${material}`)}</button>)}
      </div>
      <div aria-label={t("shape")} className="grid grid-cols-5 gap-1" role="group">
        {avatarShapes.map(shape => <button aria-label={shape.name} aria-pressed={shapeAvatar.shape === shape.id}
          className="agent-avatar-choice" key={shape.id} onClick={() => setShapeAvatar({ ...shapeAvatar, shape: shape.id })} type="button">
          <AgentAvatar thumbnail avatar={{ ...shapeAvatar, shape: shape.id }} className="!size-7 sm:!size-9" />
        </button>)}
      </div>
      <div aria-label={t("avatarColor")} className="mt-4 grid grid-cols-6 justify-items-center gap-1 sm:grid-cols-12" role="group">
        {avatarColors.map(color => <button aria-label={color} aria-pressed={shapeAvatar.color === color}
          className="flex size-7 items-center justify-center rounded-full border border-transparent aria-pressed:border-selectedBorder focus-visible:outline focus-visible:outline-brand"
          key={color} onClick={() => setShapeAvatar({ ...shapeAvatar, color })} type="button">
          <span className="size-5 rounded-full" style={{ backgroundColor: avatarPalette[color] }} />
        </button>)}
      </div>
    </div> : tab === "character" ? <CharacterPanel selected={character} onSelect={setCharacter} preview={preview} />
      : <div aria-labelledby="avatar-tab-upload" id="avatar-panel-upload" role="tabpanel">
      <button className="flex w-full flex-col items-center gap-2 rounded-xl border border-dashed border-border px-4 py-7 text-sm hover:bg-hover focus-visible:outline focus-visible:outline-brand disabled:opacity-50" disabled={!nodeId || uploading} onClick={() => input.current?.click()} onDragOver={event => event.preventDefault()} onDrop={event => { event.preventDefault(); void readImage(event.dataTransfer.files[0]); }} type="button"><Upload aria-hidden className="mb-1 text-muted" size={22} /><span>{uploading ? t("loading") : t("uploadImage")}</span><span className="text-xs text-muted">{t("imageFormats")}</span></button>
      {!nodeId ? <p className="mt-3 text-xs text-muted">{t("chooseComputerForUpload")}</p> : null}
      <input accept="image/png,image/jpeg,image/webp" aria-label={t("uploadImage")} className="sr-only" onChange={event => { void readImage(event.target.files?.[0]); event.target.value = ""; }} ref={input} tabIndex={-1} type="file" />
    </div>}
    {tab === "upload" && error ? <p className="mt-3 text-sm text-danger" role="alert">{error}</p> : null}
    {tab === "upload" && failure ? <p className="mt-3 text-sm text-danger" role="alert">{userVisibleErrorMessage(failure, t("imageReadFailed"))}</p> : null}
    <div className="mt-6 flex justify-end gap-2"><Button onClick={onClose} variant="ghost">{t("cancel")}</Button><Button disabled={!avatar || uploading} onClick={() => avatar && onSave(avatar)}>{t("done")}</Button></div>
  </DialogContent></Dialog>;
}
