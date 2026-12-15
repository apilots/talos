import type { AppProtocol } from "@talos/sdk-browser";
import { ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/shared/ui/Badge";
import { formatSwarmTimestamp, postOutcomeTone } from "../swarmPresentation";

interface SwarmBoardPostRowProps {
  post: AppProtocol.SwarmBoardPost;
  expanded: boolean;
  onToggle: () => void;
}

export function SwarmBoardPostRow({ post, expanded, onToggle }: SwarmBoardPostRowProps) {
  const { t } = useTranslation("swarm");
  return (
    <article
      data-board-seq={post.seq}
      className="rounded-xl border border-border bg-card p-3 text-xs text-ink"
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-mono font-semibold text-brand tabular-nums">#{post.seq}</span>
        <span className="font-mono font-medium">@{post.sender}</span>
        {post.recipients.length > 0 ? (
          <span className="truncate font-mono text-muted">
            → {post.recipients.map((target) => (target.startsWith("@") ? target : `@${target}`)).join(" ")}
          </span>
        ) : null}
        <Badge className="px-1.5 py-0 text-[10px]">{t(`kind.${post.kind}`)}</Badge>
        {post.outcome ? (
          <Badge tone={postOutcomeTone(post.outcome)} className="px-1.5 py-0 text-[10px]">
            {t(`outcome.${post.outcome}`)}
          </Badge>
        ) : null}
        {post.replyToSeq != null ? (
          <span className="font-mono text-[11px] text-muted">{t("board.replyTo", { seq: post.replyToSeq })}</span>
        ) : null}
        <time className="ml-auto tabular-nums text-[11px] text-muted">{formatSwarmTimestamp(post.createdAt)}</time>
      </div>
      <p
        className={
          expanded
            ? "mt-2 whitespace-pre-wrap break-words leading-5"
            : "mt-2 line-clamp-2 whitespace-pre-wrap break-words leading-5 text-muted"
        }
      >
        {post.body}
      </p>
      {expanded && post.evidence ? (
        <div className="mt-2 rounded-lg border border-divider bg-surface/70 p-2 font-mono text-[11px] text-muted">
          <div className="font-sans text-[11px] font-medium text-ink">{t("board.evidence")}</div>
          {post.evidence.checks.map((check) => (
            <div key={check.command}>[{check.passed ? "PASS" : "FAIL"}] {check.command}</div>
          ))}
          {post.evidence.touchedPaths.length > 0 ? (
            <div>{t("board.touchedPaths")}: {post.evidence.touchedPaths.join(", ")}</div>
          ) : null}
        </div>
      ) : null}
      <button
        type="button"
        aria-expanded={expanded}
        onClick={onToggle}
        className="mt-2 inline-flex items-center gap-1 text-[11px] text-muted hover:text-ink"
      >
        <ChevronDown aria-hidden="true" size={12} className={expanded ? "rotate-180" : ""} />
        {expanded ? t("board.collapse") : t("board.expand")}
      </button>
    </article>
  );
}
