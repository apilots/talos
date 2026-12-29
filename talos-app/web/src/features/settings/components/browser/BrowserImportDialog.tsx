import type { ReactNode } from "react";
import type { BrowserImportCategory, BrowserImportResult } from "@talos/sdk-app-server/desktop";
import { Cookie, History, KeyRound, Puzzle, RefreshCw, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { cn } from "@/shared/lib/cn";
import { Button } from "@/shared/ui/Button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogTitle } from "@/shared/ui/Dialog";
import { BrowserImportOptionRow } from "./BrowserImportOptionRow";
import { useBrowserImportDialog } from "./useBrowserImportDialog";

const CATEGORIES: ReadonlyArray<{ key: BrowserImportCategory; icon: ReactNode }> = [
  { key: "passwords", icon: <KeyRound size={16} strokeWidth={1.8} /> },
  { key: "cookies", icon: <Cookie size={16} strokeWidth={1.8} /> },
  { key: "history", icon: <History size={16} strokeWidth={1.8} /> },
  { key: "extensions", icon: <Puzzle size={16} strokeWidth={1.8} /> },
];

interface BrowserImportDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onImported?: (result: BrowserImportResult) => void;
}

export function BrowserImportDialog({ open, onOpenChange, onImported }: BrowserImportDialogProps) {
  const { t } = useTranslation(["settings", "common"]);
  const dialog = useBrowserImportDialog(open, onImported);

  return (
    <Dialog onOpenChange={(next) => { if (!dialog.importing) onOpenChange(next); }} open={open}>
      <DialogContent className="max-w-[440px] rounded-2xl p-5">
        <div className="flex items-start justify-between gap-3">
          <div>
            <DialogTitle className="text-base font-semibold text-ink">
              {t("settings:browserImport.title")}
            </DialogTitle>
            <DialogDescription className="mt-1 text-xs leading-5 text-muted">
              {t("settings:browserImport.subtitle")}
            </DialogDescription>
          </div>
          <DialogClose asChild>
            <button
              aria-label={t("common:close")}
              className="flex h-7 w-7 items-center justify-center rounded-lg text-muted transition hover:bg-hover hover:text-ink disabled:opacity-45"
              disabled={dialog.importing}
              type="button"
            >
              <X aria-hidden="true" size={16} strokeWidth={1.8} />
            </button>
          </DialogClose>
        </div>

        <div className="mt-4 space-y-3.5">
          {dialog.loading ? (
            <p className="text-xs text-muted">{t("settings:browserImport.loadingSources")}</p>
          ) : dialog.sourcesError ? (
            <div className="flex items-center justify-between gap-3 rounded-xl border border-danger/30 bg-danger/5 px-3.5 py-3">
              <p className="text-xs text-danger" role="alert">
                {userVisibleErrorMessage(dialog.sourcesError, t("settings:browserImport.loadError"))}
              </p>
              <Button
                className="h-7 shrink-0 rounded-lg px-2.5 py-0 text-xs"
                onClick={() => void dialog.loadSources()}
                type="button"
                variant="secondary"
              >
                {t("settings:browserImport.retry")}
              </Button>
            </div>
          ) : dialog.sources.length === 0 ? (
            <p className="rounded-xl border border-border bg-background/50 px-3.5 py-3 text-xs text-muted">
              {t("settings:browserImport.emptySources")}
            </p>
          ) : (
            <>
              <div className="flex items-center gap-2.5">
                <label className="shrink-0 text-xs font-medium text-muted" htmlFor="browser-import-source">
                  {t("settings:browserImport.fromLabel")}
                </label>
                <select
                  aria-label={t("settings:browserImport.sourceAriaLabel")}
                  className="form-control-focus h-9 min-w-0 flex-1 rounded-[10px] border border-border bg-background px-3 text-xs text-ink disabled:opacity-55"
                  disabled={dialog.importing}
                  id="browser-import-source"
                  onChange={(event) => dialog.selectProfile(event.target.value)}
                  value={dialog.selectedProfileId}
                >
                  {dialog.sources.map((source) => (
                    <option key={source.profileId} value={source.profileId}>
                      {`${source.browserName} · ${source.profileName}`}
                    </option>
                  ))}
                </select>
                <button
                  aria-label={t("settings:browserImport.refreshSources")}
                  className="flex h-9 w-9 shrink-0 items-center justify-center rounded-[10px] border border-border bg-transparent text-muted transition hover:bg-hover hover:text-ink disabled:opacity-45"
                  disabled={dialog.importing || dialog.loading}
                  onClick={() => void dialog.loadSources()}
                  title={t("settings:browserImport.refreshSources")}
                  type="button"
                >
                  <RefreshCw aria-hidden="true" size={14} />
                </button>
              </div>

              {dialog.selectedSource ? (
                <p className={cn("text-xs", dialog.selectedSource.isRunning ? "text-warning" : "text-muted")}>
                  {dialog.selectedSource.isRunning
                    ? t("settings:browserImport.runningWarning", { browser: dialog.selectedSource.browserName })
                    : t("settings:browserImport.closeHint", { browser: dialog.selectedSource.browserName })}
                </p>
              ) : null}

              <div className="divide-y divide-border overflow-hidden rounded-[1rem] border border-border bg-background/50">
                {CATEGORIES.map(({ key, icon }) => {
                  const isAvailable = dialog.selectedSource?.available[key] ?? false;
                  return (
                    <BrowserImportOptionRow
                      available={isAvailable}
                      category={key}
                      checked={dialog.effectiveSelection[key]}
                      disabled={dialog.importing || !isAvailable}
                      icon={icon}
                      importing={dialog.importing}
                      key={key}
                      onToggle={dialog.toggleCategory}
                      result={dialog.result?.items[key]}
                    />
                  );
                })}
              </div>
            </>
          )}

          {dialog.importError ? (
            <p className="rounded-xl border border-danger/30 bg-danger/5 px-3 py-2 text-xs text-danger" role="alert">
              {userVisibleErrorMessage(dialog.importError, t("settings:browserImport.importError"))}
            </p>
          ) : null}

          {dialog.result ? (
            <p className="text-xs text-success" role="status">
              {t("settings:browserImport.doneSummary", { browser: dialog.result.browserName })}
            </p>
          ) : null}
        </div>

        <div className="mt-5 flex items-center justify-end gap-2">
          <Button
            className="h-8 rounded-[10px] px-3.5 py-0 text-xs"
            disabled={dialog.importing}
            onClick={() => onOpenChange(false)}
            type="button"
            variant="secondary"
          >
            {dialog.result ? t("common:close") : t("common:cancel")}
          </Button>
          <Button
            className="h-8 rounded-[10px] px-4 py-0 text-xs"
            disabled={!dialog.selectedSource || !dialog.anySelected || dialog.importing || dialog.loading}
            onClick={() => void dialog.runImport()}
            type="button"
            variant="primary"
          >
            {dialog.importing
              ? t("settings:browserImport.importing")
              : dialog.result
                ? t("settings:browserImport.importAgain")
                : t("settings:browserImport.importAction")}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
