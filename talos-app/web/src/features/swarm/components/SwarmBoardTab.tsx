import type { AppProtocol } from "@talos/sdk-browser";
import { ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight, Radio } from "lucide-react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { useSwarmBoardQuery, type SwarmBoardQueryParams } from "../hooks/useSwarmQueries";
import { SwarmBoardPostRow } from "./SwarmBoardPostRow";

interface SwarmBoardTabProps {
  sessionId: string;
  swarmId: string;
  latestSeq: number;
  live: boolean;
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
}

const PAGE_LIMIT = 20;
const EMPTY_POSTS: ReadonlyArray<AppProtocol.SwarmBoardPost> = [];

export function SwarmBoardTab({ sessionId, swarmId, latestSeq, live, members }: SwarmBoardTabProps) {
  const { t } = useTranslation("swarm");
  const [cursor, setCursor] = useState<{ afterSeq: number | null; beforeSeq: number | null } | null>(null);
  const [sender, setSender] = useState("");
  const [recipient, setRecipient] = useState("");
  const [follow, setFollow] = useState(true);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());

  const isAtLatest = cursor === null;
  const queryParams = useMemo<SwarmBoardQueryParams>(
    () => ({
      afterSeq: cursor ? cursor.afterSeq : null,
      beforeSeq: cursor ? cursor.beforeSeq : latestSeq > 0 ? latestSeq + 1 : null,
      limit: PAGE_LIMIT,
      sender: sender || null,
      recipient: recipient || null,
    }),
    [cursor, latestSeq, sender, recipient],
  );

  const boardQuery = useSwarmBoardQuery(sessionId, swarmId, queryParams, {
    live: live && follow && isAtLatest,
  });
  const posts = boardQuery.data?.posts ?? EMPTY_POSTS;
  const effectiveLatest = boardQuery.data?.latestSeq ?? latestSeq;
  const firstSeq = posts[0]?.seq;
  const lastSeq = posts.at(-1)?.seq;

  const senderOptions = useMemo(() => {
    const names = new Set<string>(["coordinator", "monitor"]);
    for (const member of members) names.add(member.memberName);
    for (const post of posts) names.add(post.sender);
    return [...names].sort();
  }, [members, posts]);

  const recipientOptions = useMemo(() => {
    const names = new Set<string>(["all", "coordinator"]);
    for (const member of members) names.add(member.memberName);
    for (const post of posts) {
      for (const target of post.recipients) names.add(target.replace(/^@/, ""));
    }
    return [...names].sort();
  }, [members, posts]);

  const toggleExpand = (seq: number) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(seq)) next.delete(seq);
      else next.add(seq);
      return next;
    });

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-divider px-4 py-2.5 text-xs">
        <select
          aria-label={t("board.filterSender")}
          value={sender}
          onChange={(event) => {
            setSender(event.target.value);
            setCursor(null);
          }}
          className="h-8 rounded-lg border border-border bg-card px-2 text-xs text-ink"
        >
          <option value="">{t("board.allSenders")}</option>
          {senderOptions.map((name) => (
            <option key={name} value={name}>@{name}</option>
          ))}
        </select>
        <select
          aria-label={t("board.filterRecipient")}
          value={recipient}
          onChange={(event) => {
            setRecipient(event.target.value);
            setCursor(null);
          }}
          className="h-8 rounded-lg border border-border bg-card px-2 text-xs text-ink"
        >
          <option value="">{t("board.allRecipients")}</option>
          {recipientOptions.map((name) => (
            <option key={name} value={name}>@{name}</option>
          ))}
        </select>
        <Button
          type="button"
          variant={follow ? "primary" : "secondary"}
          aria-pressed={follow}
          className="ml-auto h-8 px-2.5 py-1 text-xs"
          onClick={() => {
            const next = !follow;
            setFollow(next);
            if (next) setCursor(null);
          }}
        >
          <Radio aria-hidden="true" size={12} />
          {follow ? t("board.following") : t("board.follow")}
        </Button>
      </div>

      <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-4">
        {boardQuery.error ? (
          <p role="alert" className="text-xs text-danger">
            {userVisibleErrorMessage(boardQuery.error, t("errors.loadFailed"))}
          </p>
        ) : posts.length === 0 ? (
          <p className="py-6 text-center text-xs text-muted">{t("board.empty")}</p>
        ) : (
          posts.map((post) => (
            <SwarmBoardPostRow
              key={post.seq}
              expanded={expanded.has(post.seq)}
              onToggle={() => toggleExpand(post.seq)}
              post={post}
            />
          ))
        )}
      </div>

      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-divider px-4 py-2 text-xs text-muted">
        <span className="font-mono tabular-nums">
          {firstSeq != null && lastSeq != null
            ? t("board.range", { start: firstSeq, end: lastSeq, latest: effectiveLatest })
            : `#0 / #${effectiveLatest}`}
        </span>
        <div className="flex items-center gap-1">
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" onClick={() => { setFollow(false); setCursor({ afterSeq: 0, beforeSeq: null }); }}>
            <ChevronsLeft aria-hidden="true" size={13} />{t("board.first")}
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" disabled={!firstSeq || firstSeq <= 1} onClick={() => { setFollow(false); setCursor({ beforeSeq: firstSeq ?? null, afterSeq: null }); }}>
            <ChevronLeft aria-hidden="true" size={13} />{t("board.older")}
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" disabled={!lastSeq || lastSeq >= effectiveLatest} onClick={() => { setFollow(false); setCursor({ afterSeq: lastSeq ?? null, beforeSeq: null }); }}>
            {t("board.newer")}<ChevronRight aria-hidden="true" size={13} />
          </Button>
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" onClick={() => { setFollow(true); setCursor(null); }}>
            {t("board.latest")}<ChevronsRight aria-hidden="true" size={13} />
          </Button>
        </div>
      </footer>
    </div>
  );
}
