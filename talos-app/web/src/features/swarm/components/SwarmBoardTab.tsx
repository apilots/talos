import type { AppProtocol } from "@talos/sdk-browser";
import { ArrowDown, ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import { useSwarmBoardQuery, type SwarmBoardQueryParams } from "../hooks/useSwarmQueries";
import { filterBoardPosts } from "../swarmBoardHelpers";
import { SwarmBoardFilters } from "./SwarmBoardFilters";
import { SwarmBoardPostRow } from "./SwarmBoardPostRow";

interface SwarmBoardTabProps {
  sessionId: string;
  swarmId: string;
  latestSeq: number;
  live: boolean;
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>;
  jumpSeq?: number | null;
  onJumpHandled?: () => void;
  onFocusMember?: (memberName: string) => void;
}

const PAGE_LIMIT = 20;
const EMPTY_POSTS: ReadonlyArray<AppProtocol.SwarmBoardPost> = [];

export function SwarmBoardTab({
  sessionId,
  swarmId,
  latestSeq,
  live,
  members,
  jumpSeq,
  onJumpHandled,
  onFocusMember,
}: SwarmBoardTabProps) {
  const { t } = useTranslation("swarm");
  const [cursor, setCursor] = useState<{ afterSeq: number | null; beforeSeq: number | null } | null>(null);
  const [sender, setSender] = useState("");
  const [recipient, setRecipient] = useState("");
  const [kindFilter, setKindFilter] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [follow, setFollow] = useState(true);
  const [isScrolledUp, setIsScrolledUp] = useState(false);
  const [expanded, setExpanded] = useState<ReadonlySet<number>>(() => new Set());
  const [highlightedSeq, setHighlightedSeq] = useState<number | null>(null);
  const [pendingJumpSeq, setPendingJumpSeq] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement>(null);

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

  const boardQuery = useSwarmBoardQuery(sessionId, swarmId, queryParams, { live: live && follow && isAtLatest });
  const posts = boardQuery.data?.posts ?? EMPTY_POSTS;
  const visiblePosts = useMemo(() => filterBoardPosts(posts, searchQuery, kindFilter), [posts, searchQuery, kindFilter]);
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

  const scrollToSeq = useCallback((seq: number) => {
    const element = listRef.current?.querySelector(`[data-board-seq="${seq}"]`);
    if (element instanceof HTMLElement && typeof element.scrollIntoView === "function") {
      element.scrollIntoView({ behavior: "smooth", block: "center" });
    }
  }, []);

  const handleJumpToSeq = useCallback(
    (seq: number) => {
      setHighlightedSeq(seq);
      if (posts.some((post) => post.seq === seq)) {
        scrollToSeq(seq);
        return;
      }
      setFollow(false);
      setPendingJumpSeq(seq);
      setCursor({ afterSeq: Math.max(0, seq - 1), beforeSeq: null });
    },
    [posts, scrollToSeq],
  );

  useEffect(() => {
    if (jumpSeq != null && jumpSeq > 0) {
      handleJumpToSeq(jumpSeq);
      onJumpHandled?.();
    }
  }, [jumpSeq, handleJumpToSeq, onJumpHandled]);

  useEffect(() => {
    if (pendingJumpSeq != null && posts.some((post) => post.seq === pendingJumpSeq)) {
      scrollToSeq(pendingJumpSeq);
      setPendingJumpSeq(null);
    }
  }, [pendingJumpSeq, posts, scrollToSeq]);

  const jumpToLatest = () => {
    setFollow(true);
    setCursor(null);
    setIsScrolledUp(false);
    const viewport = listRef.current;
    if (viewport && typeof viewport.scrollTo === "function") {
      viewport.scrollTo({ top: viewport.scrollHeight, behavior: "smooth" });
    }
  };

  const toggleExpand = (seq: number) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(seq)) next.delete(seq);
      else next.add(seq);
      return next;
    });

  return (
    <div className="relative flex h-full min-h-0 flex-col">
      <SwarmBoardFilters
        follow={follow}
        kindFilter={kindFilter}
        onKindChange={setKindFilter}
        onRecipientChange={(value) => { setRecipient(value); setCursor(null); }}
        onSearchChange={setSearchQuery}
        onSenderChange={(value) => { setSender(value); setCursor(null); }}
        onToggleFollow={() => { const next = !follow; setFollow(next); if (next) setCursor(null); }}
        recipient={recipient}
        recipientOptions={recipientOptions}
        searchQuery={searchQuery}
        sender={sender}
        senderOptions={senderOptions}
      />
      <div
        ref={listRef}
        onScroll={(event) => {
          const el = event.currentTarget;
          setIsScrolledUp(el.scrollHeight - el.scrollTop - el.clientHeight > 60);
        }}
        className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-4"
      >
        {boardQuery.error ? (
          <p role="alert" className="text-xs text-danger">{userVisibleErrorMessage(boardQuery.error, t("errors.loadFailed"))}</p>
        ) : visiblePosts.length === 0 ? (
          <p className="py-6 text-center text-xs text-muted">{t("board.empty")}</p>
        ) : (
          visiblePosts.map((post) => (
            <SwarmBoardPostRow
              key={post.seq}
              expanded={expanded.has(post.seq)}
              highlighted={highlightedSeq === post.seq}
              onFocusMember={onFocusMember}
              onJumpToSeq={handleJumpToSeq}
              onToggle={() => toggleExpand(post.seq)}
              post={post}
            />
          ))
        )}
      </div>
      {!follow || !isAtLatest || isScrolledUp ? (
        <button
          type="button"
          aria-label={t("board.jumpToLatestLabel")}
          data-swarm-latest-pill="true"
          onClick={jumpToLatest}
          className="absolute bottom-14 right-5 inline-flex items-center gap-1 rounded-full border border-brand/40 bg-brand px-3 py-1 text-xs font-medium text-white shadow-md transition hover:opacity-95"
        >
          <ArrowDown aria-hidden="true" size={12} />
          {t("board.jumpLatest")}
        </button>
      ) : null}
      <footer className="flex flex-wrap items-center justify-between gap-2 border-t border-divider px-4 py-2 text-xs text-muted">
        <span className="font-mono tabular-nums">
          {firstSeq != null && lastSeq != null ? t("board.range", { start: firstSeq, end: lastSeq, latest: effectiveLatest }) : `#0 / #${effectiveLatest}`}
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
          <Button type="button" variant="ghost" className="h-7 px-2 text-xs" onClick={jumpToLatest}>
            {t("board.latest")}<ChevronsRight aria-hidden="true" size={13} />
          </Button>
        </div>
      </footer>
    </div>
  );
}
