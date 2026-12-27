import { useEffect, useMemo, useState } from "react";
import { useInfiniteQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import type { MemoryEntryListRequest, MemorySearchHit } from "@talos/sdk-browser";

import { useEnvironmentKey } from "@/features/computers";
import { getTalosClient } from "@/shared/api/client";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { Button } from "@/shared/ui/Button";
import type { MemoryPageState } from "./MemoryDailyDetail";
import { MemoryErrorAlert } from "./MemoryFileListPanel";
import { useActiveEntries } from "../hooks/useActiveEntries";
import { MemoryOverview } from "./MemoryOverview";
import { ActiveMemories, MemoryFilters } from "./ActiveMemories";

const DAY = 86400;
const currentTime = () => Math.floor(Date.now() / 1000);

interface EntriesProps {
  memory: MemoryPageState;
  overview: boolean;
  target?: MemorySearchHit;
  resetTarget: () => void;
  openDate: (date: string) => void;
  showGraph: (entry: MemorySearchHit) => void;
}

export function MemoryEntries({ overview, memory, openDate, showGraph, target, resetTarget }: EntriesProps) {
  const { t } = useTranslation(["memory", "common"]);
  const environment = useEnvironmentKey();
  const [filters, setFilters] = useState<MemoryEntryListRequest>({});
  const [period, setPeriod] = useState(30);
  const [offset, setOffset] = useState(0);
  const [day, setDay] = useState(0);
  const [now, setNow] = useState(currentTime);
  useEffect(() => {
    if (offset === day) return;
    const timer = window.setTimeout(() => {
      if (offset === 0) setNow(currentTime());
      setDay(offset);
    }, 220);
    return () => window.clearTimeout(timer);
  }, [offset, day]);
  useEffect(() => {
    if (!overview || target || day !== 0) return;
    const refresh = () => setNow(currentTime());
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [overview, target, day]);
  const untilAt = (target?.occurredAt ?? now) - day * DAY;
  const request: MemoryEntryListRequest = {
    ...filters,
    ...(overview && { limit: 96, sinceAt: untilAt - period * DAY + 1, untilAt }),
    query: memory.entryQuery || undefined,
  };
  const entries = useInfiniteQuery({
    queryKey: ["talos", environment, "memory-entries", request],
    queryFn: ({ pageParam, signal }) =>
      getTalosClient().memory.listEntries({ ...request, cursor: pageParam }, { signal }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor,
    enabled: !memory.isSearchPending,
    retry: false,
  });
  const pages = useMemo(() => entries.data?.pages.flatMap((page) => page.data) ?? [], [entries.data]);
  const visible = useActiveEntries(pages);
  const items = entries.error ? [] : visible;
  const busy = entries.isLoading || memory.isSearchPending;
  const status = busy ? t("common:loading") : entries.error ? (
    <MemoryErrorAlert disabled={entries.isFetching}
      message={userVisibleErrorMessage(entries.error, t("memory:loadFailed"))}
      onRetry={() => void entries.refetch()} retryLabel={t("common:retryNow")} />
  ) : items.length ? null : t("memory:nothingMatched");

  if (overview) {
    return (
      <MemoryOverview items={busy ? [] : items} target={target} resetTarget={resetTarget} openDate={openDate} status={status}
        kind={filters.kinds?.[0]} setKind={(kind) => setFilters({ kinds: kind ? [kind] : undefined })}
        truncated={entries.hasNextPage}
        untilAt={untilAt} period={period} setPeriod={setPeriod} offset={offset} setOffset={setOffset} />
    );
  }
  return (
    <>
      <MemoryFilters filters={filters} onChange={(value) => {
        memory.selectMemory(null);
        setFilters(value);
      }} />
      {status}
      {!busy && items.length > 0 ? (
        <ActiveMemories memory={memory} items={items} openDate={openDate} showGraph={showGraph} />
      ) : null}
      {!busy && !entries.error && entries.hasNextPage ? (
        <Button disabled={entries.isFetching} onClick={() => void entries.fetchNextPage()}>
          {t("memory:loadMore")}
        </Button>
      ) : null}
    </>
  );
}
