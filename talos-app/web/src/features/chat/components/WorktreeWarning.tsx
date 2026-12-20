import * as Popover from "@radix-ui/react-popover";
import { useMutation } from "@tanstack/react-query";
import { TriangleAlert } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";

export interface WorktreeRecovery {
  path: string;
  list: () => Promise<string[]>;
  repair: (checkout: string | null) => Promise<void>;
}

const action = "rounded-md px-2 py-1 font-medium underline hover:bg-warning/15 disabled:opacity-50";

export function WorktreeWarning({ path, list, repair }: WorktreeRecovery) {
  const { t } = useTranslation("chat");
  const [open, setOpen] = useState(false);
  const targets = useMutation({ mutationFn: list });
  const change = useMutation({ mutationFn: repair });

  function renderTargets() {
    if (targets.isPending || targets.isIdle) return t("worktree.loading");
    if (targets.isError) return userVisibleErrorMessage(targets.error, t("worktree.listFailed"));
    if (targets.data.length === 0) return t("worktree.empty");

    return targets.data.map((checkout) => (
      <button type="button" key={checkout} className="block w-full break-all rounded-lg p-2 text-left hover:bg-hover"
        onClick={() => { setOpen(false); change.mutate(checkout); }}>
        {checkout}
      </button>
    ));
  }

  return (
    <div className="rounded-t-[22px] border border-b-0 border-warning/40 bg-yellow-100 px-4 py-2 text-xs text-yellow-950 dark:bg-yellow-950 dark:text-yellow-100">
      <div className="flex flex-wrap items-center gap-x-1">
        <TriangleAlert size={15} aria-hidden className="mr-1 shrink-0" />
        <span role="status" className="min-w-0 flex-1 break-all">{t("worktree.unavailable", { path })}</span>
        <Popover.Root open={open} onOpenChange={(next) => {
          setOpen(next);
          if (next) targets.mutate();
        }}>
          <Popover.Trigger asChild>
            <button type="button" disabled={change.isPending} className={action}>{t("worktree.rebind")}</button>
          </Popover.Trigger>
          <Popover.Portal>
            <Popover.Content side="top" align="end" sideOffset={6} collisionPadding={12} aria-label={t("worktree.rebind")}
              className="z-[1200] max-h-[35vh] w-[min(24rem,calc(100vw-24px))] overflow-y-auto rounded-xl border border-border bg-card p-2 text-sm text-ink shadow-panel">
              {renderTargets()}
            </Popover.Content>
          </Popover.Portal>
        </Popover.Root>
        <button type="button" disabled={change.isPending} className={action} onClick={() => change.mutate(null)}>
          {t("worktree.unbind")}
        </button>
      </div>
      {change.isError ? <p className="break-words" aria-live="polite">{userVisibleErrorMessage(change.error, t("worktree.repairFailed"))}</p> : null}
    </div>
  );
}
