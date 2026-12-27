import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import { Focus, Pause, Play } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { MemoryKind, MemorySearchHit } from "@talos/sdk-browser";

import { kinds } from "./ActiveMemories";

const MemoryGraph = lazy(() => import("./MemoryGraph"));
const colors: Record<MemoryKind, string> = {
  preference: "#9682cd", fact: "#518cba", decision: "#32a28e", task: "#d69a46", episode: "#ce7389",
};

interface OverviewProps {
  items: MemorySearchHit[];
  kind?: MemoryKind;
  setKind: (kind?: MemoryKind) => void;
  truncated: boolean;
  target?: MemorySearchHit;
  resetTarget: () => void;
  openDate: (date: string) => void;
  status: ReactNode;
  untilAt: number;
  period: number;
  setPeriod: (days: number) => void;
  offset: number;
  setOffset: (offset: number) => void;
}

export function MemoryOverview({ items, kind, setKind, truncated, target, resetTarget, openDate, status, untilAt, period, setPeriod, offset, setOffset }: OverviewProps) {
  const { t } = useTranslation("memory");
  const [selected, select] = useState(target?.memoryId);
  const [focus, setFocus] = useState<string>();
  const [zoom, setZoom] = useState(1);
  const [playing, setPlaying] = useState(false);
  const visible = useMemo(() =>
    items.filter((item) => !focus || item.source.sessionId === focus),
    [items, focus],
  );
  const requested = visible.find((item) => item.memoryId === selected);
  const missingTarget = target && selected === target.memoryId && !requested && !offset && !kind && !focus;
  const entry = missingTarget ? undefined : requested ?? visible[0];
  const related = entry?.source.sessionId
    ? visible.filter((item) => item !== entry && item.source.sessionId === entry.source.sessionId)
    : [];

  useEffect(() => {
    if (!playing) return;
    const timer = window.setTimeout(() => {
      setOffset(offset - 1);
      if (offset === 1) setPlaying(false);
    }, 900);
    return () => window.clearTimeout(timer);
  }, [offset, playing, setOffset]);

  const panel = "min-w-0 rounded-[var(--radius-panel)] border border-border bg-card";
  return (
    <div className="grid gap-5 md:grid-cols-[minmax(0,1fr)_minmax(230px,30%)]">
      <section className={`${panel} flex flex-col p-4`}>
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex flex-wrap gap-1">
            {kinds.map((value) => (
              <button key={value} type="button" aria-pressed={kind === value}
                className="flex items-center gap-1 rounded px-1.5 py-1 hover:bg-hover aria-pressed:bg-selected"
                onClick={() => { setKind(value === kind ? undefined : value); setFocus(undefined); }}>
                <span className="size-2 rounded-full" style={{ background: colors[value] }} />{t(value)}
              </button>
            ))}
          </div>
          <select aria-label={t("period")} className="rounded border border-border bg-card p-1"
            value={period} onChange={(event) => setPeriod(Number(event.target.value))}>
            {[7, 14, 30].map((days) => <option key={days} value={days}>{t("days", { days })}</option>)}
          </select>
        </div>
        <div className="grid h-[clamp(260px,50vh,570px)] place-items-center overflow-hidden text-muted">
          {entry ? (
            <Suspense fallback={null}>
              <MemoryGraph items={visible} colors={colors} selected={entry} select={select} zoom={zoom} />
            </Suspense>
          ) : status ?? t(missingTarget ? "outsideGraph" : "nothingMatched")}
        </div>
        <div className="flex items-center justify-between text-xs text-muted">
          {t(truncated && !focus ? "graphLimit" : "searchResultsCount", { count: visible.length })}
          <div className="flex rounded border border-border text-ink">
            <button className="p-2" type="button" aria-label={t("zoomOut")} onClick={() => setZoom(Math.max(0.6, zoom - 0.2))}>−</button>
            <button type="button" onClick={() => setZoom(1)}>{Math.round(zoom * 100)}%</button>
            <button className="p-2" type="button" aria-label={t("zoomIn")} onClick={() => setZoom(Math.min(2.4, zoom + 0.2))}>+</button>
          </div>
        </div>
        <div className="mt-4 flex items-center gap-3 border-t border-border pt-4 text-xs text-muted">
          <button type="button" aria-label={playing ? t("pause") : t("play")} onClick={() => {
            if (offset === 0) setOffset(29);
            setPlaying(!playing);
          }}>{playing ? <Pause size={15} /> : <Play size={15} />}</button>
          <input type="range" min={-29} max={0} value={-offset} aria-label={t("to")}
            className="min-w-0 flex-1 accent-brand" onChange={(event) => {
              setPlaying(false);
              setOffset(-Number(event.target.value));
            }} />
          {target ? <button type="button" onClick={resetTarget}>{t("now")}</button> : null}
          <time>{new Date(untilAt * 1000).toLocaleDateString()}</time>
        </div>
      </section>
      <aside className={`${panel} max-h-[70vh] space-y-4 overflow-auto p-5 [overflow-wrap:anywhere]`}>
        {entry ? (
          <>
            <div className="flex items-center gap-2 text-xs text-muted">
              <span className="size-2 rounded-full" style={{ background: colors[entry.kind] }} />
              {t(entry.kind)} · {t("importance")} · {t(entry.importance)}
            </div>
            <h2 className="text-xl font-medium">{entry.title}</h2>
            <p className="leading-6 text-muted">{entry.preview}</p>
            <button type="button" onClick={() => openDate(entry.source.date)}>{entry.source.date} ↗</button>
          </>
        ) : null}
        {related.length || focus ? (
          <div className="border-t border-border pt-4">
            <div className="mb-2 flex items-center justify-between">
              {t("sameSession")}
              <button type="button" aria-pressed={Boolean(focus)} aria-label={t("focus")}
                className="rounded p-1 aria-pressed:bg-selected"
                onClick={() => { setFocus(focus ? undefined : entry?.source.sessionId ?? undefined); }}>
                <Focus size={16} />
              </button>
            </div>
            {related.map((item) => (
              <button type="button" key={item.memoryId} onClick={() => select(item.memoryId)}
                className="block w-full truncate rounded p-2 text-left hover:bg-hover">{item.title}</button>
            ))}
          </div>
        ) : null}
      </aside>
    </div>
  );
}
