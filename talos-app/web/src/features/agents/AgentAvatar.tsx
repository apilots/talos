import { useEffect, useRef, useState, type RefObject } from "react";
import { useQuery } from "@tanstack/react-query";
import { ImageOff } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useProductScope } from "../computers/hooks";
import { cn } from "@/shared/lib/cn";
import { isCharacter, avatarPalette, type AgentAvatarValue } from "./avatar-options";
import type { AgentActivityStatus } from "./agent-status";
import { animateAvatar, type AvatarInteraction } from "./avatar-animation";
import type { AvatarPreview, Motion } from "./avatar-motion";
import "./agents.css";

// Keep the gaze responsive inside a small face while tracking the rest of the row.
function gazeAxis(distance: number, face: number, area: number) {
  const limit = (size: number) => Math.max(-1, Math.min(1, distance * 2 / Math.max(1, size)));
  return 0.6 * limit(face) + 0.4 * limit(area);
}

export function AgentAvatar({ avatar, nodeId, className, interactionRef, preview, thumbnail = false, interactive, status = "idle" }: {
  avatar: AgentAvatarValue;
  nodeId?: string;
  className?: string;
  interactionRef?: RefObject<HTMLElement | null>;
  status?: AgentActivityStatus;
  preview?: AvatarPreview;
  thumbnail?: boolean;
  interactive?: AvatarInteraction;
}) {
  const { t } = useTranslation("agents");
  const canvas = useRef<HTMLCanvasElement>(null);
  const motion = useRef<Motion | undefined>(undefined);
  const preset = avatar.type === "preset" ? avatar : undefined;
  const shape = preset?.shape;
  const material = preset?.material ?? "flat";
  const color = preset?.color;
  useEffect(() => {
    if (!canvas.current || !shape || !color) return;
    return animateAvatar(canvas.current, { shape, material, color: avatarPalette[color] }, status, motion, thumbnail, interactive, preview);
  }, [shape, color, material, status, thumbnail, interactive, preview]);
  const element = useRef<HTMLSpanElement>(null);
  const activeStatus = status !== "idle" ? status : undefined;
  const statusLabel = activeStatus && !preview ? t(`status.${activeStatus}`) : undefined;
  useEffect(() => {
    const target = element.current;
    const area = interactionRef?.current ?? target;
    if (!target || !area || thumbnail || !shape) return;
    const followPointer = (event: PointerEvent) => {
      if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
      const bounds = area.getBoundingClientRect();
      const face = target.getBoundingClientRect();
      const x = gazeAxis(event.clientX - face.left - face.width / 2, face.width, bounds.width);
      const y = gazeAxis(event.clientY - face.top - face.height / 2, face.height, bounds.height);
      target.style.setProperty("--gaze-x", String(x));
      target.style.setProperty("--gaze-y", String(y));
    };
    const reset = () => target.removeAttribute("style");
    area.addEventListener("pointermove", followPointer);
    area.addEventListener("pointerleave", reset);
    area.addEventListener("pointercancel", reset);
    return () => {
      area.removeEventListener("pointermove", followPointer);
      area.removeEventListener("pointerleave", reset);
      area.removeEventListener("pointercancel", reset);
      reset();
    };
  }, [shape, thumbnail, interactionRef]);
  if (avatar.type === "image") {
    return nodeId
      ? <AgentImageAvatar className={className} fileId={avatar.fileId} nodeId={nodeId} status={activeStatus} statusLabel={statusLabel} />
      : <ImageOff aria-hidden className={className} />;
  }
  return <span aria-hidden={statusLabel ? undefined : "true"} className={cn("agent-avatar", className)}
    title={statusLabel} data-status={activeStatus} data-shape={shape} data-tone={color} data-material={isCharacter(shape) ? undefined : material} ref={element}>
    <canvas aria-hidden="true" ref={canvas} className={isCharacter(shape) ? "size-full" : "agent-avatar-object"} width={96} height={96} />
    {activeStatus && statusLabel ? <span aria-label={statusLabel} className="sr-only" data-status={activeStatus} role="status" /> : null}
  </span>;
}

function AgentImageAvatar({ className, fileId, nodeId, status, statusLabel }: {
  className?: string;
  fileId: string;
  nodeId: string;
  status?: Exclude<AgentActivityStatus, "idle">;
  statusLabel?: string;
}) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();

  const file = useQuery({ queryKey: ["talos", scope, "agent-avatar", nodeId, fileId], queryFn: async () => (await getTalosClient({ service: "files", nodeId })).files.content({ fileId }), staleTime: Infinity, retry: false });
  const [image, setImage] = useState<{ data: typeof file.data; url: string }>();
  const source = image?.data === file.data ? image?.url : undefined;
  useEffect(() => {
    if (!file.data) return;
    const url = URL.createObjectURL(new Blob([new Uint8Array(file.data.data).buffer], { type: file.data.file.mimeType }));
    setImage({ data: file.data, url });
    return () => URL.revokeObjectURL(url);
  }, [file.data]);
  return <span aria-hidden={status ? undefined : "true"} className={cn("agent-avatar agent-avatar-image bg-hover", className)} data-status={status} title={file.error ? userVisibleErrorMessage(file.error, t("imageReadFailed")) : statusLabel}>
    <span aria-hidden="true" className="agent-avatar-image-frame">{file.error ? <ImageOff className="size-full p-2 text-muted" /> : source ? <img alt="" src={source} /> : null}</span>
    {status && statusLabel ? <span aria-label={statusLabel} className="agent-avatar-status" data-status={status} role="status" /> : null}
  </span>;
}
