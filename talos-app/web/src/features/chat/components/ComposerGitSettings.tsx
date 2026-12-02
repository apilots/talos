import * as Popover from "@radix-ui/react-popover";
import type { AppProtocol } from "@talos/sdk-core";
import { ArrowLeft, Check, ChevronRight, Ellipsis, GitBranch, GitFork, Plus, Search } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/shared/lib/cn";

export interface ComposerGitSettingsProps {
  context: AppProtocol.GitCheckoutContext;
  placement?: AppProtocol.GitPlacement;
  disabled?: boolean;
  showCheckout?: boolean;
  onChange: (placement?: AppProtocol.GitPlacement) => void;
}

type View = "settings" | "branches" | "name";

const row = "flex min-h-9 w-full items-center gap-2 rounded-lg px-2.5 text-left text-sm text-ink hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand";

export function ComposerGitSettings({ context, placement, disabled, showCheckout, onChange }: ComposerGitSettingsProps) {
  const { t } = useTranslation("chat");
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<View>("settings");
  const [query, setQuery] = useState("");
  const [name, setName] = useState("");
  const worktree = placement?.kind === "createWorktree";
  const currentRef = context.currentBranch ?? undefined;
  const selectedRef = placement?.kind === "checkoutBranch" ? `refs/heads/${placement.name}`
    : worktree || placement?.kind === "createBranch" ? placement.baseRef ?? currentRef
      : currentRef;
  const selected = context.branches.find((branch) => branch.fullRef === selectedRef);
  const branchLabel = placement?.kind === "createBranch" ? placement.name
    : selected?.name ?? t("gitSettings.currentCheckout");
  const branches = context.branches.filter((branch) =>
    (worktree || branch.kind === "local") &&
    branch.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()),
  );

  function stageBranch(branch?: AppProtocol.GitBranchRef) {
    if (worktree) onChange({ kind: "createWorktree", baseRef: branch?.fullRef });
    else onChange(branch && branch.fullRef !== currentRef ? { kind: "checkoutBranch", name: branch.name } : undefined);
    setOpen(false);
  }

  function toggleWorktree() {
    if (!worktree) {
      onChange({ kind: "createWorktree", baseRef: selectedRef === currentRef ? undefined : selectedRef });
    } else {
      onChange(selected?.kind === "local" && selected.fullRef !== currentRef
        ? { kind: "checkoutBranch", name: selected.name }
        : undefined);
    }
  }

  function openBranches() {
    setQuery("");
    setView("branches");
  }

  return (
    <Popover.Root open={open} onOpenChange={(next) => { setOpen(next); if (next) setView("settings"); }}>
      <Popover.Trigger asChild>
        <button
          aria-label={t("gitSettings.title")}
          type="button"
          disabled={disabled}
          className="inline-flex min-h-9 items-center rounded-lg px-2 text-muted hover:bg-hover hover:text-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand disabled:opacity-40"
        >
          <Ellipsis aria-hidden="true" size={16} />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          aria-label={t("gitSettings.title")}
          align="start" side="top" sideOffset={6} collisionPadding={12}
          className="z-[1200] w-[min(18rem,calc(100vw-24px))] rounded-xl border border-border bg-card p-1.5 text-ink shadow-panel"
        >
          {view === "settings" ? <>
            <p className="px-2.5 py-1 text-xs text-muted">{t("gitSettings.title")}</p>
            {showCheckout ? <p className="truncate px-2.5 pb-1 text-xs text-muted" title={context.checkoutRoot}>{context.checkoutRoot}</p> : null}
            <button type="button" role="switch" aria-checked={worktree} className={row} onClick={toggleWorktree}>
              <GitFork aria-hidden="true" size={15} />
              <span className="flex-1">{t("gitSettings.newWorktree")}</span>
              <span aria-hidden="true" className={cn("inline-flex h-4 w-7 items-center rounded-full p-0.5", worktree ? "justify-end bg-brand" : "bg-border")}>
                <span className="size-3 rounded-full bg-card" />
              </span>
            </button>
            <button type="button" aria-label={`${t("gitSettings.branch")} ${branchLabel}`} className={row} onClick={openBranches}>
              <GitBranch aria-hidden="true" size={15} />
              <span>{t("gitSettings.branch")}</span>
              <span className="ml-auto min-w-0 truncate text-xs text-muted">{branchLabel}</span>
              <ChevronRight aria-hidden="true" size={14} className="shrink-0 text-muted" />
            </button>
          </> : null}
          {view === "branches" ? <>
            <button type="button" className={row} onClick={() => setView("settings")}>
              <ArrowLeft aria-hidden="true" size={15} /> {t("gitSettings.branch")}
            </button>
            <label className="mx-1 flex items-center gap-2 rounded-lg border border-border px-2 focus-within:ring-2 focus-within:ring-brand">
              <Search aria-hidden="true" size={14} className="text-muted" />
              <input
                autoFocus type="search" aria-label={t("gitSettings.search")}
                placeholder={t("gitSettings.search")} value={query} onChange={(event) => setQuery(event.target.value)}
                className="min-h-9 min-w-0 flex-1 bg-transparent text-sm outline-none"
              />
            </label>
            <div className="my-1 max-h-[min(14rem,35vh)] overflow-y-auto">
              {!query && !currentRef ? (
                <button type="button" className={row} aria-pressed={!selectedRef} onClick={() => stageBranch()}>
                  {t("gitSettings.currentCheckout")}
                </button>
              ) : null}
              {branches.map((branch) => (
                <button key={branch.fullRef} type="button" className={row} aria-pressed={selectedRef === branch.fullRef}
                  onClick={() => stageBranch(branch)}>
                  <GitBranch aria-hidden="true" size={14} className="shrink-0 text-muted" />
                  <span className="flex-1 truncate">{branch.name}</span>
                  {selectedRef === branch.fullRef ? <Check aria-hidden="true" size={14} /> : null}
                </button>
              ))}
              {branches.length === 0 ? <p className="px-2.5 py-2 text-xs text-muted">{t("gitSettings.noBranches")}</p> : null}
            </div>
            {!worktree ? (
              <div className="border-t border-border pt-1">
                <button type="button" className={row} onClick={() => { setName(placement?.kind === "createBranch" ? placement.name : ""); setView("name"); }}>
                  <Plus aria-hidden="true" size={15} /> {t("gitSettings.createBranch")}
                </button>
              </div>
            ) : null}
          </> : null}
          {view === "name" ? (
            <form className="space-y-1" onSubmit={(event) => {
              event.preventDefault();
              if (!name.trim()) return;
              onChange({ kind: "createBranch", name: name.trim(), baseRef: selectedRef });
              setOpen(false);
            }}>
              <button type="button" className={row} onClick={openBranches}>
                <ArrowLeft aria-hidden="true" size={15} /> {t("gitSettings.branch")}
              </button>
              <input
                autoFocus aria-label={t("gitSettings.branchName")} placeholder={t("gitSettings.branchName")}
                className="form-control-focus mx-1 min-h-9 w-[calc(100%-0.5rem)] rounded-lg border border-border bg-transparent px-2 text-sm"
                value={name} onChange={(event) => setName(event.target.value)}
              />
              <button type="submit" disabled={!name.trim()} className={cn(row, "text-brand disabled:opacity-40")}>
                <Plus aria-hidden="true" size={15} /> {t("gitSettings.stageBranch")}
              </button>
            </form>
          ) : null}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  );
}
