import { ChevronLeft, ChevronRight, Pause, Play, Radio, SkipBack } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";

export type PlaybackSpeed = 1 | 2 | 4;

interface SwarmGraphPlaybackBarProps {
  minSeq: number;
  maxSeq: number;
  currentSeq: number;
  isLive: boolean;
  playing: boolean;
  speed: PlaybackSpeed;
  onFirst: () => void;
  onPrev: () => void;
  onTogglePlay: () => void;
  onNext: () => void;
  onSpeedChange: (speed: PlaybackSpeed) => void;
  onScrub: (seq: number) => void;
  onResetLive: () => void;
}

export function SwarmGraphPlaybackBar({
  minSeq,
  maxSeq,
  currentSeq,
  isLive,
  playing,
  speed,
  onFirst,
  onPrev,
  onTogglePlay,
  onNext,
  onSpeedChange,
  onScrub,
  onResetLive,
}: SwarmGraphPlaybackBarProps) {
  const { t } = useTranslation("swarm");
  const disabled = maxSeq <= 0;

  return (
    <div
      role="region"
      aria-label={t("graph.playbackLabel")}
      className="flex flex-wrap items-center gap-1.5 rounded-xl border border-border bg-card px-3 py-2 text-xs"
    >
      <Button type="button" variant="ghost" className="size-7 p-0" aria-label={t("graph.playbackFirst")} disabled={disabled} onClick={onFirst}>
        <SkipBack aria-hidden="true" size={13} />
      </Button>
      <Button type="button" variant="ghost" className="size-7 p-0" aria-label={t("graph.playbackPrev")} disabled={disabled || currentSeq <= minSeq} onClick={onPrev}>
        <ChevronLeft aria-hidden="true" size={13} />
      </Button>
      <Button type="button" variant="secondary" className="size-7 p-0" aria-label={playing ? t("graph.playbackPause") : t("graph.playbackPlay")} disabled={disabled} onClick={onTogglePlay}>
        {playing ? <Pause aria-hidden="true" size={13} /> : <Play aria-hidden="true" size={13} />}
      </Button>
      <Button type="button" variant="ghost" className="size-7 p-0" aria-label={t("graph.playbackNext")} disabled={disabled || currentSeq >= maxSeq} onClick={onNext}>
        <ChevronRight aria-hidden="true" size={13} />
      </Button>

      <input
        type="range"
        aria-label={t("graph.playbackScrubber")}
        className="mx-1 min-w-[90px] flex-1 accent-brand"
        disabled={disabled}
        max={Math.max(maxSeq, 1)}
        min={Math.max(minSeq, 1)}
        value={Math.max(minSeq, Math.min(currentSeq, Math.max(maxSeq, 1)))}
        onChange={(event) => onScrub(Number.parseInt(event.target.value, 10))}
      />

      <span className="font-mono text-[11px] text-muted tabular-nums">
        {t("graph.playbackStep", { seq: currentSeq, max: maxSeq })}
      </span>

      <select
        aria-label={t("graph.playbackSpeed")}
        className="h-7 rounded-md border border-border bg-surface px-1.5 font-mono text-[11px] text-ink"
        value={speed}
        onChange={(event) => onSpeedChange(Number.parseInt(event.target.value, 10) as PlaybackSpeed)}
      >
        <option value={1}>1x</option>
        <option value={2}>2x</option>
        <option value={4}>4x</option>
      </select>

      <Button
        type="button"
        variant={isLive ? "primary" : "secondary"}
        className="h-7 px-2 text-[11px]"
        onClick={onResetLive}
      >
        <Radio aria-hidden="true" size={11} />
        {t("graph.playbackLive")}
      </Button>
    </div>
  );
}
