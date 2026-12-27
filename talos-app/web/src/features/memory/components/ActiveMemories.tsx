import { useState } from "react";
import { ChevronDown, SlidersHorizontal } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { MemoryEntryListRequest, MemoryImportance, MemoryKind, MemorySearchHit } from "@talos/sdk-browser";

import { MarkdownRenderer } from "@/widgets/message-list/MarkdownRenderer";
import type { MemoryPageState } from "./MemoryDailyDetail";

export const kinds: MemoryKind[] = ["preference", "fact", "decision", "task", "episode"];
const importance: MemoryImportance[] = ["high", "normal", "low"];

function endOfDay(date: string) {
  const end = new Date(date + "T00:00:00");
  end.setDate(end.getDate() + 1);
  return end.getTime() / 1000 - 1;
}

export function MemoryFilters({ filters, onChange }: {
  filters: MemoryEntryListRequest;
  onChange: (filters: MemoryEntryListRequest) => void;
}) {
  const { t } = useTranslation("memory");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const field = "rounded-[var(--radius-control)] border border-border bg-card px-2 py-1.5";
  return (
    <details>
      <summary className="flex w-fit cursor-pointer items-center gap-2 text-muted">
        <SlidersHorizontal size={15} />{t("filters")} {Object.values(filters).filter(Boolean).length || ""}
      </summary>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <select aria-label={t("kind")} className={field} value={filters.kinds?.[0] ?? ""}
          onChange={({ target }) => onChange({ ...filters, kinds: target.value ? [target.value as MemoryKind] : undefined })}>
          <option value="">{t("kind")}</option>
          {kinds.map((kind) => <option value={kind} key={kind}>{t(kind)}</option>)}
        </select>
        <select aria-label={t("importance")} className={field} value={filters.importance ?? ""}
          onChange={({ target }) => onChange({ ...filters, importance: target.value as MemoryImportance || undefined })}>
          <option value="">{t("importance")}</option>
          {importance.map((level) => <option value={level} key={level}>{t(level)}</option>)}
        </select>
        <input type="date" className={field} aria-label={t("from")} value={from} max={to}
          onChange={({ target }) => {
            setFrom(target.value);
            onChange({ ...filters, sinceAt: target.value ? new Date(target.value + "T00:00:00").getTime() / 1000 : undefined });
          }} />
        <input type="date" className={field} aria-label={t("to")} min={from} value={to}
          onChange={({ target }) => {
            setTo(target.value);
            onChange({ ...filters, untilAt: target.value ? endOfDay(target.value) : undefined });
          }} />
        <button type="button" onClick={() => { setFrom(""); setTo(""); onChange({}); }}>{t("reset")}</button>
      </div>
    </details>
  );
}

export function ActiveMemories({ memory, items, openDate, showGraph }: {
  memory: MemoryPageState;
  items: MemorySearchHit[];
  openDate: (date: string) => void;
  showGraph: (item: MemorySearchHit) => void;
}) {
  const { t } = useTranslation(["memory", "common"]);
  return (
    <div className="divide-y divide-border rounded-[var(--radius-panel)] border border-border bg-card">
      {items.map((entry) => {
        const open = memory.selectedMemoryId === entry.memoryId;
        const detail = memory.selectedMemory;
        return (
          <article key={entry.memoryId}>
            <button type="button" aria-expanded={open} onClick={() => memory.selectMemory(open ? null : entry.memoryId)}
              className="flex w-full items-center gap-3 px-5 py-4 text-left hover:bg-hover">
              <span className="min-w-0 flex-1">
                <span className="block truncate font-medium">{entry.title}</span>
                <span className="mt-1 block truncate text-muted">{entry.preview}</span>
              </span>
              <time className="text-xs text-muted">{entry.source.date}</time>
              <ChevronDown size={15} className={open ? "rotate-180" : ""} />
            </button>
            {open ? (
              <div className="space-y-3 px-5 pb-5">
                {memory.isLoadingMemory ? t("common:loading") : null}
                {memory.memoryError ? <p role="alert">{memory.memoryError}</p> : null}
                {detail?.memoryId === entry.memoryId ? (
                  <MarkdownRenderer hideMetadata className="markdown-body prose prose-sm max-w-none" text={detail.body} />
                ) : null}
                <div className="flex flex-wrap items-center gap-4 text-xs text-muted">
                  {t(entry.kind)} · {t("memory:importance")} · {t(entry.importance)}
                  <button type="button" className="text-ink" onClick={() => showGraph(entry)}>{t("memory:graph")}</button>
                  <button type="button" className="text-ink" onClick={() => openDate(entry.source.date)}>{t("memory:openDailyMemory")} ↗</button>
                </div>
              </div>
            ) : null}
          </article>
        );
      })}
    </div>
  );
}
