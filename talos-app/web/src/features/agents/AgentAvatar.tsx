import { useEffect, useId, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { ImageOff } from "lucide-react";
import { useTranslation } from "react-i18next";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { useProductScope } from "../computers/hooks";
import { cn } from "@/shared/lib/cn";
import { avatarShapes, type AgentAvatarValue } from "./avatar-options";
import "./agents.css";

export function AgentAvatar({ avatar, nodeId, className }: { avatar: AgentAvatarValue; nodeId?: string; className?: string }) {
  const gradient = useId();
  const element = useRef<HTMLSpanElement>(null);
  if (avatar.type === "image") return <AgentImageAvatar className={className} fileId={avatar.fileId} nodeId={nodeId} />;
  const shape = avatarShapes.find(item => item.id === avatar.shape)!;
  function followPointer(event: PointerEvent<HTMLSpanElement>) {
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const rect = event.currentTarget.getBoundingClientRect();
    const x = Math.max(-1, Math.min(1, (event.clientX - rect.left - rect.width / 2) / (rect.width / 2)));
    const y = Math.max(-1, Math.min(1, (event.clientY - rect.top - rect.height / 2) / (rect.height / 2)));
    event.currentTarget.style.setProperty("--tilt-x", `${-y * 10}deg`);
    event.currentTarget.style.setProperty("--tilt-y", `${x * 16}deg`);
    event.currentTarget.style.setProperty("--gaze-x", `${x * 3.5}px`);
    event.currentTarget.style.setProperty("--gaze-y", `${y * 2.5}px`);
  }
  return <span aria-hidden="true" className={cn("agent-avatar", className)} data-tone={avatar.color} onPointerMove={followPointer} onPointerLeave={() => element.current?.removeAttribute("style")} ref={element}>
    <span className="agent-avatar-object">
      {[5, 4, 3, 2, 1].map(depth => <svg className="agent-avatar-depth" key={depth} style={{ "--depth": depth } as CSSProperties} viewBox="0 0 48 48"><path d={shape.path} /></svg>)}
      <svg className="agent-avatar-front" viewBox="0 0 48 48">
        <defs><linearGradient id={gradient} x1="0" y1="0" x2=".3" y2="1"><stop offset="0" stopColor="white" stopOpacity=".3" /><stop offset=".4" stopColor="white" stopOpacity=".025" /><stop offset="1" stopColor="black" stopOpacity=".35" /></linearGradient></defs>
        <path d={shape.path} /><path d={shape.path} fill={`url(#${gradient})`} />
        <g className="agent-avatar-gaze"><g className="agent-avatar-eyes"><rect x="17" y="18" width="4.5" height="12" rx="2.25" /><rect x="26" y="18" width="4.5" height="12" rx="2.25" /></g></g>
      </svg>
    </span>
  </span>;
}

function AgentImageAvatar({ className, fileId, nodeId }: { className?: string; fileId: string; nodeId?: string }) {
  const { t } = useTranslation("agents");
  const scope = useProductScope();
  const [source, setSource] = useState<string>();
  const file = useQuery({ queryKey: ["talos", scope, "agent-avatar", nodeId, fileId], queryFn: async () => (await getTalosClient({ service: "server" })).files.content({ fileId }), staleTime: Infinity, retry: false });
  useEffect(() => {
    if (!file.data) return;
    const url = URL.createObjectURL(new Blob([new Uint8Array(file.data.data).buffer], { type: file.data.file.mimeType }));
    setSource(url);
    return () => URL.revokeObjectURL(url);
  }, [file.data]);
  return <span aria-hidden="true" className={cn("agent-avatar agent-avatar-image bg-hover", className)} title={file.error ? userVisibleErrorMessage(file.error, t("imageReadFailed")) : undefined}>{file.error ? <ImageOff className="size-full p-2 text-muted" /> : source ? <img alt="" src={source} /> : null}</span>;
}
