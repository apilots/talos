import type { SwarmBoardPost } from "../view";
import { ChevronDown } from "lucide-react";
import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";
import { openResourceLink } from "@/shared/lib/open-resource";
import { Badge } from "@/shared/ui/Badge";
import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import {
  extractReferencedSeqs,
  linkifyBoardMarkdown,
  parseSwarmLink,
} from "../swarmBoardHelpers";
import { formatSwarmTimestamp, postOutcomeTone } from "../swarmPresentation";

interface SwarmBoardPostRowProps {
  post: SwarmBoardPost;
  expanded: boolean;
  highlighted?: boolean;
  onToggle: () => void;
  onJumpToSeq?: (seq: number) => void;
  onFocusMember?: (memberName: string) => void;
}

export function SwarmBoardPostRow({
  post,
  expanded,
  highlighted = false,
  onToggle,
  onJumpToSeq,
  onFocusMember,
}: SwarmBoardPostRowProps) {
  const { t } = useTranslation("swarm");
  const markdownBody = useMemo(() => linkifyBoardMarkdown(post.body), [post.body]);
  const referencedSeqs = useMemo(
    () =>
      extractReferencedSeqs(post.body, [
        post.seq,
        ...(post.replyToSeq != null ? [post.replyToSeq] : []),
      ]),
    [post.body, post.seq, post.replyToSeq],
  );

  const handleOpenLink = async (href: string) => {
    const target = parseSwarmLink(href);
    if (target?.kind === "seq") {
      onJumpToSeq?.(target.seq);
      return;
    }
    if (target?.kind === "member") {
      onFocusMember?.(target.memberName);
      return;
    }
    await openResourceLink(href);
  };

  return (
    <article
      data-board-seq={post.seq}
      data-highlighted={highlighted ? "true" : undefined}
      className={cn(
        "rounded-xl border bg-card p-3 text-xs text-ink transition-shadow",
        highlighted ? "border-brand bg-brand/5 ring-2 ring-brand/40" : "border-border",
      )}
    >
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          onClick={() => onJumpToSeq?.(post.seq)}
          className="font-mono font-semibold text-brand tabular-nums hover:underline"
        >
          #{post.seq}
        </button>
        <button
          type="button"
          onClick={() => onFocusMember?.(post.sender)}
          className="font-mono font-medium hover:text-brand hover:underline"
        >
          @{post.sender}
        </button>
        {post.recipients.length > 0 ? (
          <span className="flex flex-wrap items-center gap-1 font-mono text-muted">
            <span aria-hidden="true">→</span>
            {post.recipients.map((target) => {
              const clean = target.replace(/^@/, "");
              return (
                <button
                  key={clean}
                  type="button"
                  onClick={() => onFocusMember?.(clean)}
                  className="hover:text-brand hover:underline"
                >
                  @{clean}
                </button>
              );
            })}
          </span>
        ) : null}
        {post.kind && <Badge className="px-1.5 py-0 text-[10px]">{t(`kind.${post.kind}`)}</Badge>}
        {post.outcome ? (
          <Badge tone={postOutcomeTone(post.outcome)} className="px-1.5 py-0 text-[10px]">
            {t(`outcome.${post.outcome}`)}
          </Badge>
        ) : null}
        {post.replyToSeq != null ? (
          <button
            type="button"
            onClick={() => onJumpToSeq?.(post.replyToSeq!)}
            className="font-mono text-[11px] text-muted hover:text-brand hover:underline"
          >
            {t("board.replyTo", { seq: post.replyToSeq })}
          </button>
        ) : null}
        {post.createdAt != null && <time className="ml-auto tabular-nums text-[11px] text-muted">{formatSwarmTimestamp(post.createdAt)}</time>}
      </div>
      <MarkdownRenderer
        className={cn(
          "mt-2 break-words text-xs leading-5 [&>*:first-child]:mt-0 [&>*:last-child]:mb-0 [&_a]:text-brand [&_a]:underline",
          expanded ? "text-ink" : "line-clamp-3 text-muted",
        )}
        onOpenLink={handleOpenLink}
        text={markdownBody}
      />
      {referencedSeqs.length > 0 ? (
        <div className="mt-2 flex flex-wrap items-center gap-1.5" data-board-seq-refs={post.seq}>
          {referencedSeqs.map((seq) => (
            <button
              key={seq}
              type="button"
              aria-label={t("board.jumpToPost", { seq })}
              onClick={() => onJumpToSeq?.(seq)}
              className="inline-flex items-center rounded-md border border-border bg-surface px-1.5 py-0.5 font-mono text-[11px] font-medium text-brand tabular-nums hover:border-brand/50 hover:underline"
            >
              #{seq}
            </button>
          ))}
        </div>
      ) : null}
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
