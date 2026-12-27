import { useEffect, useState } from "react";
import { Search } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { MemorySearchHit } from "@talos/sdk-browser";

import { useEnvironmentKey } from "@/features/computers";
import { Input } from "@/shared/ui/Input";
import { selectionClasses } from "@/shared/ui/controlStyles";
import { useMemoryPage } from "../hooks/useMemoryPage";
import { MemoryDailyDetail } from "./MemoryDailyDetail";
import { MemoryErrorAlert, MemoryFileListPanel } from "./MemoryFileListPanel";
import { MemoryEntries } from "./MemoryEntries";

const tabs = ["overview", "active", "daily"] as const;
type Tab = (typeof tabs)[number];

export function MemoryViews({ canEdit }: { canEdit: boolean }) {
  const environment = useEnvironmentKey();
  return <MemoryBrowser key={environment} canEdit={canEdit} />;
}

function MemoryBrowser({ canEdit }: { canEdit: boolean }) {
  const { t } = useTranslation(["memory", "common"]);
  const [tab, setTab] = useState<Tab>("overview");
  const [target, setTarget] = useState<MemorySearchHit>();
  const [editing, setEditing] = useState(false);
  const memory = useMemoryPage(tab === "daily");
  const searching = Boolean(memory.query.trim());
  const showResults = !memory.isSearchPending && !memory.isSearching && !memory.searchError && memory.searchResults.length > 0;

  useEffect(() => {
    if (!canEdit) setEditing(false);
  }, [canEdit]);

  function openDate(date: string) {
    if (memory.isSaving) return;
    if (date !== memory.selectedDate) {
      if (memory.isDirty && !window.confirm(t("memory:discardDraft"))) return;
      setEditing(false);
    }
    memory.selectDate(date);
    setTab("daily");
  }

  return (
    <div className="min-w-0 space-y-5 text-sm text-ink">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <nav className="flex w-full gap-1 rounded-[var(--radius-control)] border border-border bg-card p-1 sm:w-auto">
          {tabs.map((item) => (
            <button
              type="button"
              key={item}
              aria-pressed={tab === item}
              className={`flex-1 rounded-[var(--radius-control)] px-3 py-1.5 ${tab === item ? selectionClasses.selected : selectionClasses.idle}`}
              onClick={() => {
                setTab(item);
                setTarget(undefined);
                memory.selectMemory(null);
              }}
            >
              {item}
            </button>
          ))}
        </nav>
        <label className="relative w-full sm:w-72">
          <Search size={15} className="absolute left-3 top-3 text-muted" />
          <Input type="search" value={memory.query} aria-label={t("common:search")}
            className="h-10 bg-card pl-9" placeholder={t("memory:searchPlaceholder")}
            onChange={(event) => {
              setTarget(undefined);
              memory.setQuery(event.target.value);
            }} />
        </label>
      </div>
      {tab !== "daily" ? (
        <MemoryEntries key={target?.memoryId ?? tab}
          memory={memory}
          overview={tab === "overview"}
          target={target}
          resetTarget={() => setTarget(undefined)}
          openDate={openDate}
          showGraph={(entry) => {
            setTarget(entry);
            setTab("overview");
            memory.setQuery("");
            memory.selectMemory(null);
          }}
        />
      ) : (
        <div className="grid gap-5 md:grid-cols-[230px_minmax(0,1fr)]">
          <div className="max-h-60 overflow-auto md:max-h-[72vh]">
            <MemoryFileListPanel
              isFetchingList={memory.isFetchingList}
              isLoadingList={memory.isLoadingList}
              isSearching={memory.isSearching}
              listDates={searching ? memory.searchResultDates : memory.files.map((file) => file.date)}
              listError={memory.listError}
              onRetryList={() => void memory.retryList()}
              onRetrySearch={() => void memory.retrySearch()}
              onSelectDate={openDate}
              searchBusy={memory.isSearchPending || memory.isSearching}
              searchError={memory.searchError}
              selectedDate={memory.selectedDate}
              showingSearch={searching}
            />
          </div>
          {(!searching || showResults) && (
            <section className="min-w-0 rounded-[var(--radius-panel)] border border-border bg-card p-5">
              {searching ? (
                memory.searchResults.map((entry) => (
                  <button key={entry.memoryId} type="button" onClick={() => openDate(entry.source.date)}
                    className="block w-full rounded-[var(--radius-control)] p-3 text-left hover:bg-hover">
                    <span className="text-xs text-muted">{entry.source.date}</span>
                    <div className="truncate font-medium">{entry.title}</div>
                    <div className="truncate text-muted">{entry.preview}</div>
                  </button>
                ))
              ) : memory.detailError ? (
                <MemoryErrorAlert disabled={memory.isFetchingDetail} message={memory.detailError}
                  onRetry={() => void memory.retryDetail()} retryLabel={t("common:retryNow")} />
              ) : memory.isLoadingDetail ? t("common:loading") : (
                <MemoryDailyDetail canEdit={canEdit} memory={memory} editorMode={editing ? "edit" : "preview"}
                  setEditorMode={(mode) => setEditing(mode === "edit")} />
              )}
            </section>
          )}
        </div>
      )}
    </div>
  );
}
