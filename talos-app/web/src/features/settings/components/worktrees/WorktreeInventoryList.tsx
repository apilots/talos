import { useEffect, useRef, useState } from "react";
import type { WorktreeInventoryItem, WorktreeInventoryRepo } from "@talos/sdk-browser";
import { ChevronDown, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";

import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";
import { SettingsConfirmDialog } from "../SettingsRowControls";
import { WorktreeInventoryRow } from "./WorktreeInventoryRow";

export function WorktreeInventoryList({
  repos,
  loading,
  refreshing,
  error,
  askBeforeDelete,
  removingCheckout,
  removeError,
  removeNotice,
  onRefresh,
  onRemove,
}: {
  repos: WorktreeInventoryRepo[];
  loading: boolean;
  refreshing: boolean;
  error: unknown;
  askBeforeDelete: boolean;
  removingCheckout: string | null;
  removeError: unknown;
  removeNotice: string | null;
  onRefresh: () => void;
  onRemove: (item: WorktreeInventoryItem) => void;
}) {
  const { t } = useTranslation(["settings", "common"]);
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [copiedPath, setCopiedPath] = useState<string | null>(null);
  const [pendingRemoval, setPendingRemoval] = useState<WorktreeInventoryItem | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => () => {
    if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
  }, []);

  function handleCopy(path: string) {
    void navigator.clipboard?.writeText(path).catch(() => {});
    setCopiedPath(path);
    if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
    copyTimerRef.current = window.setTimeout(() => {
      copyTimerRef.current = null;
      setCopiedPath((prev) => (prev === path ? null : prev));
    }, 1500);
  }

  function requestRemove(item: WorktreeInventoryItem) {
    if (askBeforeDelete) setPendingRemoval(item);
    else onRemove(item);
  }

  return (
    <section className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-semibold text-ink">{t("settings:worktreesPanel.listHeading")}</h3>
        <Button className="h-8 px-3 text-xs" disabled={refreshing} onClick={onRefresh} type="button" variant="secondary">
          <RefreshCw
            aria-hidden="true"
            className={cn("mr-1.5", refreshing && "animate-spin motion-reduce:animate-none")}
            size={13}
          />
          {t("settings:worktreesPanel.refresh")}
        </Button>
      </div>

      {error ? (
        <p className="text-sm text-danger" role="alert">
          {userVisibleErrorMessage(error, t("settings:worktreesPanel.loadError"))}
        </p>
      ) : null}
      {removeError ? (
        <p className="text-sm text-danger" role="alert">
          {userVisibleErrorMessage(removeError, t("settings:worktreesPanel.removeError"))}
        </p>
      ) : null}
      {removeNotice ? (
        <p className="text-xs text-muted" role="status">{removeNotice}</p>
      ) : null}

      {loading ? (
        <p className="text-sm text-muted">{t("settings:worktreesPanel.loading")}</p>
      ) : repos.length === 0 ? (
        <div className="rounded-[1.05rem] border border-dashed border-border/80 bg-card/45 px-5 py-6 text-sm text-muted">
          {t("settings:worktreesPanel.empty")}
        </div>
      ) : (
        <div className="overflow-hidden rounded-[1.05rem] border border-border/80 bg-card/45 divide-y divide-border/70">
          {repos.map((repo) => {
            const expanded = !collapsed[repo.repoRoot];
            return (
              <div key={repo.repoRoot}>
                <button
                  aria-expanded={expanded}
                  className="flex w-full items-center justify-between gap-3 px-5 py-3 text-left transition hover:bg-hover/50"
                  onClick={() =>
                    setCollapsed((prev) => ({ ...prev, [repo.repoRoot]: !prev[repo.repoRoot] }))
                  }
                  type="button"
                >
                  <span className="truncate text-sm font-medium text-ink">{repo.repoName}</span>
                  <span className="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted">
                    <span>{t("settings:worktreesPanel.repoCount", { count: repo.items.length })}</span>
                    <ChevronDown
                      aria-hidden="true"
                      className={cn("transition-transform", expanded && "rotate-180")}
                      size={14}
                    />
                  </span>
                </button>

                {expanded ? (
                  <div className="divide-y divide-border/70 border-t border-border/70">
                    {repo.items.map((item) => (
                      <WorktreeInventoryRow
                        copied={copiedPath === item.checkout}
                        item={item}
                        key={item.checkout}
                        onCopy={() => handleCopy(item.checkout)}
                        onRemove={() => requestRemove(item)}
                        removing={removingCheckout === item.checkout}
                      />
                    ))}
                  </div>
                ) : null}
              </div>
            );
          })}
        </div>
      )}

      <SettingsConfirmDialog
        body={t("settings:worktreesPanel.removeConfirmBody")}
        cancelLabel={t("common:cancel")}
        confirmLabel={t("settings:worktreesPanel.removeConfirmAction")}
        meta={
          pendingRemoval
            ? `${pendingRemoval.branch ?? t("settings:worktreesPanel.detachedHead")}\n${pendingRemoval.checkout}`
            : undefined
        }
        onCancel={() => setPendingRemoval(null)}
        onConfirm={() => {
          if (!pendingRemoval) return;
          const target = pendingRemoval;
          setPendingRemoval(null);
          onRemove(target);
        }}
        open={Boolean(pendingRemoval)}
        pending={Boolean(removingCheckout)}
        title={t("settings:worktreesPanel.removeConfirmTitle")}
      />
    </section>
  );
}
