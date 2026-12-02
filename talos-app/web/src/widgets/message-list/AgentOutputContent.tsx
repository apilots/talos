import type { AgentMessageBlockContent } from "@talos/sdk-core";
import { Paperclip } from "lucide-react";
import { useTranslation } from "react-i18next";
import { defaultUrlTransform } from "react-markdown";

import { ResourceLink } from "@/shared/ui/ResourceLink";
import { FileImage } from "./FileImage";

type OutputContent = Extract<AgentMessageBlockContent, { type: "attachment" | "resourceReference" }>;

export function AgentOutputContent({ content }: { content: OutputContent }) {
  const { t } = useTranslation("chat");
  return <section className="space-y-1 px-1 py-2" data-agent-output={content.type}>
    <p className="text-xs font-medium text-muted">{t(`outputSource.${content.data.role}`)}</p>
    {content.type === "attachment" ? <ManagedFile {...content.data} /> : <ResourceReference {...content.data} />}
  </section>;
}

function ManagedFile({ fileId, mimeType, label }: { fileId: string; mimeType: string; label: string }) {
  const essence = mimeType.split(";")[0].trim().toLowerCase();
  return essence.startsWith("image/") ? <FileImage fileId={fileId} label={label} /> : (
    <ResourceLink className="inline-flex w-fit max-w-full items-center gap-1.5 rounded-lg border border-border bg-card px-2.5 py-1.5 text-xs text-muted hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand"
      href={`talos-file://${fileId}`}>
      <Paperclip aria-hidden="true" className="shrink-0" size={13} /><span className="break-all">{label}</span>
    </ResourceLink>
  );
}

function ResourceReference({ uri, title, mimeType }: { uri: string; title: string | null; mimeType: string | null }) {
  const href = defaultUrlTransform(uri);
  return <div className="space-y-1 break-all text-xs text-muted">
    {href ? <ResourceLink className="rounded underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand" href={href}>{title ?? uri}</ResourceLink> : <span>{title ?? uri}</span>}
    {title && title !== uri ? <p>{uri}</p> : null}
    {mimeType ? <p>{mimeType}</p> : null}
  </div>;
}
