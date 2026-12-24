import { useTranslation } from "react-i18next";

import { selectionClasses } from "@/shared/ui/controlStyles";
import { Button } from "@/shared/ui/Button";
import { Panel } from "@/shared/ui/Panel";

export function MemoryErrorAlert({
  disabled,
  message,
  onRetry,
  retryLabel,
  className = "space-y-3 rounded-[var(--radius-control)] border border-danger/20 bg-danger/5 px-3.5 py-3 text-sm text-danger",
}: {
  disabled: boolean;
  message: string;
  onRetry: () => void;
  retryLabel: string;
  className?: string;
}) {
  return (
    <div role="alert" className={className}>
      <p>{message}</p>
      <Button disabled={disabled} onClick={onRetry} type="button" variant="secondary">
        {retryLabel}
      </Button>
    </div>
  );
}

interface MemoryFileListPanelProps {
  showingSearch: boolean;
  searchBusy: boolean;
  isSearching: boolean;
  isLoadingList: boolean;
  isFetchingList: boolean;
  searchError: string | null;
  listError: string | null;
  listDates: string[];
  selectedDate: string | null;
  onSelectDate: (date: string) => void;
  onRetrySearch: () => void;
  onRetryList: () => void;
}

export function MemoryFileListPanel({
  showingSearch,
  searchBusy,
  isSearching,
  isLoadingList,
  isFetchingList,
  searchError,
  listError,
  listDates,
  selectedDate,
  onSelectDate,
  onRetrySearch,
  onRetryList,
}: MemoryFileListPanelProps) {
  const { t } = useTranslation(["memory", "common"]);

  return (
    <div className="space-y-4">
      <Panel className="rounded-[var(--radius-panel)] border-border/70 bg-card/[0.78] p-2.5">
        <div className="mb-2 flex items-center justify-between px-2 pt-2 text-[11px] uppercase tracking-[0.22em] text-muted/80">
          {showingSearch ? t("memory:matchingFiles") : t("memory:recentFiles")}
          <span className="rounded-[var(--radius-control)] border border-border/65 bg-background/65 px-2 py-0.5 text-[10px] tracking-[0.16em]">
            {(showingSearch ? searchError : listError) ? "—" : listDates.length}
          </span>
        </div>
        <div className="space-y-1">
          {showingSearch && searchBusy ? (
            <div className="px-3 py-4 text-sm text-muted">{t("memory:searching")}</div>
          ) : showingSearch && searchError ? (
            <MemoryErrorAlert
              disabled={isSearching}
              message={searchError}
              onRetry={onRetrySearch}
              retryLabel={t("common:retryNow")}
            />
          ) : !showingSearch && isLoadingList ? (
            <div className="px-3 py-4 text-sm text-muted">{t("common:loading")}</div>
          ) : !showingSearch && listError ? (
            <MemoryErrorAlert
              disabled={isFetchingList}
              message={listError}
              onRetry={onRetryList}
              retryLabel={t("common:retryNow")}
            />
          ) : listDates.length === 0 ? (
            <div className="px-3 py-4 text-sm text-muted">
              {showingSearch ? t("memory:nothingMatched") : t("memory:noMemoryDetail")}
            </div>
          ) : (
            listDates.map((date) => (
              <button
                className={[
                  "w-full rounded-[var(--radius-control)] border px-3.5 py-3 text-left transition",
                  selectedDate === date
                    ? `shadow-none ${selectionClasses.selected} ${selectionClasses.border}`
                    : `border-transparent hover:border-border/60 ${selectionClasses.idle}`,
                ].join(" ")}
                key={date}
                onClick={() => onSelectDate(date)}
                type="button"
              >
                <div className="font-medium">{date}</div>
                <div className="mt-1 text-xs text-muted">{t("memory:dailyMemory")}</div>
              </button>
            ))
          )}
        </div>
      </Panel>
    </div>
  );
}
