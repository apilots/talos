import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { MarkdownRenderer } from "./MarkdownRenderer";
import { ToolContentItems } from "./ToolResultRenderer";

export function hasSessionPresentation(presentation: AppProtocol.AgentSessionPresentation) {
  return Boolean(presentation.plans.length || presentation.notices.length || presentation.compactions.length || presentation.usage);
}

export function SessionActivityPresentation({ presentation }: { presentation: AppProtocol.AgentSessionPresentation }) {
  const { t } = useTranslation("chat");
  if (!hasSessionPresentation(presentation)) return null;
  return <div aria-label={t("sessionActivity.presentation.title")} className="space-y-3 text-xs text-muted" role="group">
    {presentation.notices.map((notice, index) => <article key={index} role={notice.severity.type === "error" ? "alert" : undefined}
      className={cn("space-y-1 border-l-2 pl-3", notice.severity.type === "error" ? "border-danger/50 text-danger" : notice.severity.type === "warning" ? "border-warning/50 text-warning" : "border-border")}>
      <p className="font-medium">{notice.title}</p>
      {notice.severity.type === "other" ? <p>{notice.severity.data}</p> : null}
      {notice.description ? <p className="whitespace-pre-wrap break-words">{notice.description}</p> : null}
    </article>)}
    {presentation.plans.map(plan => <details key={plan.planId}>
      <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("sessionActivity.presentation.plan")}</summary>
      <div className="py-2">
        {plan.content.type === "markdown" ? <MarkdownRenderer className="prose prose-sm max-w-none text-ink" interactiveCodeReferences={false} text={plan.content.data} />
          : plan.content.type === "items" ? <ol className="space-y-2">{plan.content.data.map((entry, index) => <li className="space-y-1" key={index}>
            <p className="whitespace-pre-wrap break-words text-ink">{entry.content}</p>
            <p>{entry.status.type === "other" ? entry.status.data : t(`sessionActivity.presentation.status.${entry.status.type}`)} · {t("sessionActivity.presentation.priority", { priority: entry.priority.type === "other" ? entry.priority.data : t(`sessionActivity.presentation.priorityLabel.${entry.priority.type}`) })}</p>
          </li>)}</ol>
            : <p>{t("sessionActivity.presentation.unsupportedPlan", { kind: plan.content.data.kind })}</p>}
      </div>
    </details>)}
    {presentation.usage ? <Usage usage={presentation.usage} /> : null}
    {presentation.compactions.map(compaction => <details key={compaction.compactionId}>
      <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">
        {t("sessionActivity.presentation.compaction")} · {compaction.status.type === "other" ? compaction.status.data : t(`sessionActivity.presentation.status.${compaction.status.type}`)}
      </summary>
      <div className="space-y-2 py-2">
        {compaction.error ? <p className="whitespace-pre-wrap break-words text-danger" role="alert">{compaction.error}</p> : null}
        <ToolContentItems items={compaction.summary} />
      </div>
    </details>)}
  </div>;
}

function Usage({ usage }: { usage: AppProtocol.AgentSessionUsage }) {
  const { t } = useTranslation("chat");
  const values: Array<[string, string | null]> = [["contextUsed", usage.used], ["contextSize", usage.size]];
  if (usage.tokens) {
    values.push(["totalTokens", usage.tokens.totalTokens], ["inputTokens", usage.tokens.inputTokens],
      ["outputTokens", usage.tokens.outputTokens], ["thoughtTokens", usage.tokens.thoughtTokens],
      ["cachedReadTokens", usage.tokens.cachedReadTokens], ["cachedWriteTokens", usage.tokens.cachedWriteTokens]);
  }
  if (usage.cost) values.push(["cost", `${usage.cost.amount} ${usage.cost.currency}`]);
  const reported = values.filter((entry): entry is [string, string] => entry[1] !== null);
  return <details>
    <summary className="w-fit cursor-pointer rounded py-1 focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand">{t("sessionActivity.presentation.usage")}</summary>
    {reported.length ? <dl className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-4 gap-y-1 py-2">
      {reported.map(([key, value]) => <div className="contents" key={key}><dt>{t(`sessionActivity.presentation.${key}`)}</dt><dd className="break-all text-right font-mono text-ink">{value}</dd></div>)}
    </dl> : <p className="py-2">{t("sessionActivity.presentation.usageUnknown")}</p>}
  </details>;
}
