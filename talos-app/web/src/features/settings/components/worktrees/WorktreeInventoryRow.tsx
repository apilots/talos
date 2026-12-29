import type { WorktreeInventoryItem } from "@talos/sdk-browser";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";
import { SettingsStatusDot } from "../SettingsRowControls";

export function WorktreeInventoryRow({
  item,
  copied,
  removing,
  onCopy,
  onRemove,
}: {
  item: WorktreeInventoryItem;
  copied: boolean;
  removing: boolean;
  onCopy: () => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation("settings");
  const primaryTitle =
    item.sessions[0]?.title ?? item.branch ?? t("worktreesPanel.untitledChat");
  const extraChats = Math.max(0, item.sessions.length - 1);
  const blockedRunning = item.state === "active";
  const blockedDirty = item.dirty;
  const removeDisabled = blockedRunning || blockedDirty || removing;
  const status = blockedRunning
    ? { label: t("worktreesPanel.statusRunning"), tone: "success" as const }
    : item.state === "missing"
      ? { label: t("worktreesPanel.statusMissing"), tone: "warning" as const }
      : blockedDirty
        ? { label: t("worktreesPanel.statusDirty"), tone: "warning" as const }
        : { label: t("worktreesPanel.statusIdle"), tone: "default" as const };
  const removeTitle = blockedRunning
    ? t("worktreesPanel.removeDisabledRunning")
    : blockedDirty
      ? t("worktreesPanel.removeDisabledDirty")
      : t("worktreesPanel.removeTooltip");

  return (
    <div className="flex flex-wrap items-center justify-between gap-4 px-5 py-3.5">
      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="truncate text-sm font-medium text-ink">{primaryTitle}</span>
          {extraChats > 0 ? (
            <span className="text-xs text-muted">
              {t("worktreesPanel.extraChats", { count: extraChats })}
            </span>
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted">
          <span className="font-mono text-ink">
            {item.branch ?? t("worktreesPanel.detachedHead")}
          </span>
          <span>·</span>
          <span className="truncate font-mono" title={item.checkout}>
            {item.checkout}
          </span>
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-2.5">
        <SettingsStatusDot label={status.label} tone={status.tone} />
        <Button className="h-8 px-2.5 text-xs" onClick={onCopy} type="button" variant="secondary">
          {copied ? t("worktreesPanel.copiedPath") : t("worktreesPanel.copyPath")}
        </Button>
        <Button
          className={cn("h-8 px-2.5 text-xs", !removeDisabled && "text-danger hover:bg-danger/10")}
          disabled={removeDisabled}
          onClick={onRemove}
          title={removeTitle}
          type="button"
          variant="secondary"
        >
          {removing ? t("worktreesPanel.removing") : t("worktreesPanel.remove")}
        </Button>
      </div>
    </div>
  );
}
