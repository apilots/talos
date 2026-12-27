import type { AppProtocol } from "@talos/sdk-browser";
import { ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import type { SwarmSession } from "../SwarmProvider";
import { useSwarmBoardQuery } from "../hooks/useSwarmQueries";

export function SwarmBoardTab({ session, task }: { session: SwarmSession; task: AppProtocol.SwarmTaskSnapshot }) {
  const { t } = useTranslation("swarm");
  const [cursor, setCursor] = useState<Omit<AppProtocol.SwarmBoardPageRequest, "limit"> | null>(null);
  const board = useSwarmBoardQuery(session, task, {
    limit: 20,
    ...(cursor ?? { afterSeq: null, beforeSeq: task.latestSeq > 0 ? task.latestSeq + 1 : null }),
  });
  const posts = board.data?.posts ?? [];
  const effectiveLatest = Math.max(task.latestSeq, board.data?.latestSeq ?? 0);
  const firstSeq = posts[0]?.seq;
  const lastSeq = posts.at(-1)?.seq;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-4 text-xs">
        {board.error ? (
          <p role="alert" className="text-danger">{userVisibleErrorMessage(board.error, t("errors.loadFailed"))}</p>
        ) : board.isPending ? (
          <p className="text-muted">{t("common:loading")}</p>
        ) : !posts.length ? (
          <p className="py-6 text-center text-muted">{t("board.empty")}</p>
        ) : posts.map(post => (
          <article key={post.seq} className="rounded-lg border border-divider bg-card p-3">
            <header className="font-mono text-muted">#{post.seq} · {post.sender}</header>
            <p className="mt-1 whitespace-pre-wrap break-words leading-5 text-ink">{post.body}</p>
          </article>
        ))}
      </div>
      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-divider px-4 py-2 text-xs text-muted">
        <span className="font-mono tabular-nums">
          {firstSeq != null && lastSeq != null ? t("board.range", { start: firstSeq, end: lastSeq, latest: effectiveLatest }) : `#0 / #${effectiveLatest}`}
        </span>
        <div className="flex items-center gap-1">
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" onClick={() => { setCursor({ afterSeq: 0, beforeSeq: null }); }}>
            <ChevronsLeft aria-hidden="true" size={13} />{t("board.first")}
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" disabled={!firstSeq || firstSeq <= 1} onClick={() => { setCursor({ beforeSeq: firstSeq ?? null, afterSeq: null }); }}>
            <ChevronLeft aria-hidden="true" size={13} />{t("board.older")}
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" disabled={!lastSeq || lastSeq >= effectiveLatest} onClick={() => { setCursor({ afterSeq: lastSeq ?? null, beforeSeq: null }); }}>
            {t("board.newer")}<ChevronRight aria-hidden="true" size={13} />
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" onClick={() => setCursor(null)}>
            {t("board.latest")}<ChevronsRight aria-hidden="true" size={13} />
          </Button>
        </div>
      </footer>
    </div>
  );
}
