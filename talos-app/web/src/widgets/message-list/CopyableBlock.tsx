import type { ReactNode } from "react";
import { Check, Copy, ThumbsDown, ThumbsUp } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCopyText } from "@/shared/hooks/useCopyText";

export function CopyableBlock({
  children,
  copiedLabel,
  copyLabel,
  copyText,
  helpfulLabel,
  notHelpfulLabel,
  responseActions,
  responseCompletedAtMs,
  responseActionInset = false,
  variant = "hover",
}: {
  children: ReactNode;
  copiedLabel: string;
  copyLabel: string;
  copyText: string;
  helpfulLabel?: string;
  notHelpfulLabel?: string;
  responseActions?: ReactNode;
  responseCompletedAtMs?: number | null;
  responseActionInset?: boolean;
  variant?: "hover" | "response";
}) {
  const { i18n } = useTranslation();
  const date = responseCompletedAtMs && Number.isFinite(responseCompletedAtMs) ? new Date(responseCompletedAtMs) : null;
  const { copied, copy: copyBlock } = useCopyText(copyText);

  return (
    <div className="group relative">
      {children}
      {variant === "response" ? (
        <div
          className={responseActionInset ? "ml-11 mt-2 flex items-center gap-0.5 md:ml-12" : "mt-2 flex items-center gap-0.5"}
          data-response-actions="true"
        >
          <button
            aria-label={copied ? copiedLabel : copyLabel}
            className="flex size-7 items-center justify-center rounded-md text-muted/75 transition-colors hover:bg-hover hover:text-ink focus:outline-none focus:ring-2 focus:ring-brand/25"
            onClick={() => void copyBlock()}
            title={copied ? copiedLabel : copyLabel}
            type="button"
          >
            {copied ? <Check size={14} /> : <Copy size={14} />}
          </button>
          <button
            aria-label={helpfulLabel}
            className="flex size-7 items-center justify-center rounded-md text-muted/75 transition-colors hover:bg-hover hover:text-ink focus:outline-none focus:ring-2 focus:ring-brand/25"
            data-placeholder-action="true"
            title={helpfulLabel}
            type="button"
          >
            <ThumbsUp size={14} />
          </button>
          <button
            aria-label={notHelpfulLabel}
            className="flex size-7 items-center justify-center rounded-md text-muted/75 transition-colors hover:bg-hover hover:text-ink focus:outline-none focus:ring-2 focus:ring-brand/25"
            data-placeholder-action="true"
            title={notHelpfulLabel}
            type="button"
          >
            <ThumbsDown size={14} />
          </button>
          {responseActions}
          {date && Number.isFinite(date.valueOf()) ? (
            <time dateTime={date.toISOString()} title={date.toLocaleString(i18n.resolvedLanguage)} className="ml-1 whitespace-nowrap text-xs tabular-nums text-muted/75">
              {date.toLocaleString(i18n.resolvedLanguage, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}
            </time>
          ) : null}
        </div>
      ) : (
        <button
          aria-label={copied ? copiedLabel : copyLabel}
          className="absolute right-2 top-2 z-10 flex size-8 items-center justify-center rounded-[0.7rem] border border-border/70 bg-card text-muted opacity-0 transition hover:border-brand/35 hover:text-brand focus:opacity-100 focus:outline-none focus:ring-2 focus:ring-brand/30 group-hover:opacity-100"
          onClick={() => void copyBlock()}
          title={copied ? copiedLabel : copyLabel}
          type="button"
        >
          {copied ? <Check size={15} /> : <Copy size={15} />}
        </button>
      )}
    </div>
  );
}
