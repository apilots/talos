import * as Slider from "@radix-ui/react-slider";
import { ChevronLeft, ChevronRight, Pause, Play, Radio, SkipBack } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/shared/ui/Button";
import { Select } from "@/shared/ui/Select";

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

const speedOptions = [
  { value: "1", label: "1x" },
  { value: "2", label: "2x" },
  { value: "4", label: "4x" },
];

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
  const minVal = Math.max(minSeq, 1);
  const maxVal = Math.max(maxSeq, 1);
  const sliderMax = Math.max(maxVal, minVal + 1);
  const sliderDisabled = disabled || maxVal <= minVal;
  const clampedVal = Math.max(minVal, Math.min(currentSeq, maxVal));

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

      <Slider.Root
        className="relative mx-1 flex h-5 min-w-[90px] flex-1 touch-none select-none items-center data-[disabled]:opacity-50"
        disabled={sliderDisabled}
        max={sliderMax}
        min={minVal}
        step={1}
        value={[clampedVal]}
        onValueChange={([next]) => {
          if (!sliderDisabled && typeof next === "number") onScrub(next);
        }}
      >
        <Slider.Track className="relative h-1.5 flex-1 overflow-hidden rounded-full bg-surface">
          <Slider.Range className="absolute h-full rounded-full bg-brand" />
        </Slider.Track>
        <Slider.Thumb
          aria-disabled={sliderDisabled}
          aria-label={t("graph.playbackScrubber")}
          className="block size-3.5 rounded-full border border-brand bg-card shadow-sm transition hover:scale-110 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
        />
      </Slider.Root>

      <span className="font-mono text-[11px] text-muted tabular-nums">
        {t("graph.playbackStep", { seq: currentSeq, max: maxSeq })}
      </span>

      <Select
        aria-label={t("graph.playbackSpeed")}
        className="h-7 w-auto shrink-0 rounded-md px-2 font-mono text-[11px]"
        options={speedOptions}
        value={String(speed)}
        onValueChange={(value) => onSpeedChange(Number.parseInt(value, 10) as PlaybackSpeed)}
      />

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
