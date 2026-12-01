import type { AgentMessageBlockContent } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";
import { Paperclip } from "lucide-react";
import { defaultUrlTransform } from "react-markdown";

import { ResourceLink } from "@/shared/ui/ResourceLink";
import { FileImage } from "./FileImage";

export function ManagedContentFile({ fileId, mimeType, label }: { fileId: string; mimeType: string; label: string }) {
  const essence = mimeType.split(";")[0].trim().toLowerCase();
  return essence.startsWith("image/") ? <FileImage fileId={fileId} label={label} /> : (
    <ResourceLink className="inline-flex w-fit max-w-full items-center gap-1.5 rounded-lg border border-border bg-card px-2.5 py-1.5 text-xs text-muted hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand"
      href={`talos-file://${fileId}`}>
      <Paperclip aria-hidden="true" className="shrink-0" size={13} /><span className="break-all">{label}</span>
    </ResourceLink>
  );
}

export function ExternalContentReference({ uri, title, mimeType }: { uri: string; title: string | null; mimeType: string | null }) {
  const href = defaultUrlTransform(uri);
  return <div className="space-y-1 break-all text-xs text-muted">
    {href ? <ResourceLink className="rounded underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand" href={href}>{title ?? uri}</ResourceLink> : <span>{title ?? uri}</span>}
    {title && title !== uri ? <p>{uri}</p> : null}
    {mimeType ? <p>{mimeType}</p> : null}
  </div>;
}

export function RichMessageContent({ content }: { content: Extract<AgentMessageBlockContent, { type: "attachment" | "resourceReference" }> }) {
  const { t } = useTranslation("chat");
  return <div className="space-y-1">
    <p className="text-xs font-medium text-muted">{t(`sessionActivity.messageKind.${content.data.role}`)}</p>
    {content.type === "attachment" ? <ManagedContentFile fileId={content.data.fileId} mimeType={content.data.mimeType} label={content.data.label} />
      : <ExternalContentReference uri={content.data.uri} title={content.data.title} mimeType={content.data.mimeType} />}
  </div>;
}
