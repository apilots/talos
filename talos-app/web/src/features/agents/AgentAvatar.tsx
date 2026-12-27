import { useEffect, useId, useRef, useState, type CSSProperties, type RefObject } from "react";
import { useQuery } from "@tanstack/react-query";
import { ImageOff } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useProductScope } from "../computers/hooks";
import { cn } from "@/shared/lib/cn";
import { avatarShapes, type AgentAvatarValue } from "./avatar-options";
import type { AgentActivityStatus } from "./agent-status";
import "./agents.css";

export function AgentAvatar({ avatar, nodeId, className, interactionRef, status = "idle" }: {
  avatar: AgentAvatarValue;
  nodeId?: string;
  className?: string;
  interactionRef?: RefObject<HTMLElement | null>;
  status?: AgentActivityStatus;
}) {
  const { t } = useTranslation("agents");
  const gradient = useId();
  const element = useRef<HTMLSpanElement>(null);
  const activeStatus = status !== "idle" ? status : undefined;
  const statusLabel = activeStatus ? t(`status.${activeStatus}`) : undefined;
  useEffect(() => {
    const target = element.current;
    const area = interactionRef?.current ?? target;
    if (!target || !area) return;
    const followPointer = (event: PointerEvent) => {
      if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
      const bounds = area.getBoundingClientRect();
      const face = target.getBoundingClientRect();
      const x = Math.max(-1, Math.min(1, (event.clientX - face.left - face.width / 2) / (bounds.width / 2)));
      const y = Math.max(-1, Math.min(1, (event.clientY - face.top - face.height / 2) / (bounds.height / 2)));
      target.style.setProperty("--tilt-x", `${-y * 10}deg`);
      target.style.setProperty("--tilt-y", `${x * 16}deg`);
      target.style.setProperty("--gaze-x", `${x * 3.5}px`);
      target.style.setProperty("--gaze-y", `${y * 2.5}px`);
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
  }, [avatar.type, interactionRef]);
  if (avatar.type === "image") {
    return nodeId
      ? <AgentImageAvatar className={className} fileId={avatar.fileId} nodeId={nodeId} status={activeStatus} statusLabel={statusLabel} />
      : <ImageOff aria-hidden className={className} />;
  }
  const shape = avatarShapes.find(item => item.id === avatar.shape)!;
  return <span aria-hidden={activeStatus ? undefined : "true"} className={cn("agent-avatar", className)} data-status={activeStatus} data-tone={avatar.color} ref={element}>
    <span aria-hidden="true" className="agent-avatar-object">
      {[5, 4, 3, 2, 1].map(depth => <svg className="agent-avatar-depth" key={depth} style={{ "--depth": depth } as CSSProperties} viewBox="0 0 48 48"><path d={shape.path} /></svg>)}
      <svg className="agent-avatar-front" viewBox="0 0 48 48">
        <defs><linearGradient id={gradient} x1="0" y1="0" x2=".3" y2="1"><stop offset="0" stopColor="white" stopOpacity=".3" /><stop offset=".4" stopColor="white" stopOpacity=".025" /><stop offset="1" stopColor="black" stopOpacity=".35" /></linearGradient></defs>
        <path d={shape.path} /><path d={shape.path} fill={`url(#${gradient})`} />
        <g className="agent-avatar-gaze"><g className="agent-avatar-eyes"><rect x="17" y="18" width="4.5" height="12" rx="2.25" /><rect x="26" y="18" width="4.5" height="12" rx="2.25" /></g></g>
      </svg>
    </span>
    {activeStatus && statusLabel ? <span aria-label={statusLabel} className="agent-avatar-status" data-status={activeStatus} role="status" title={statusLabel} /> : null}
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
  return <span aria-hidden={status ? undefined : "true"} className={cn("agent-avatar agent-avatar-image bg-hover", className)} data-status={status} title={file.error ? userVisibleErrorMessage(file.error, t("imageReadFailed")) : undefined}>
    <span aria-hidden="true" className="agent-avatar-image-frame">{file.error ? <ImageOff className="size-full p-2 text-muted" /> : source ? <img alt="" src={source} /> : null}</span>
    {status && statusLabel ? <span aria-label={statusLabel} className="agent-avatar-status" data-status={status} role="status" title={statusLabel} /> : null}
  </span>;
}
