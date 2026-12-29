import type { ReactNode } from "react";
import type { BrowserImportCategory, BrowserImportItemResult } from "@talos/sdk-app-server/desktop";
import { AlertTriangle, CheckCircle2, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";

interface BrowserImportOptionRowProps {
  category: BrowserImportCategory;
  icon: ReactNode;
  checked: boolean;
  disabled: boolean;
  importing: boolean;
  available: boolean;
  result?: BrowserImportItemResult;
  onToggle: (category: BrowserImportCategory) => void;
}

export function BrowserImportOptionRow({
  category,
  icon,
  checked,
  disabled,
  importing,
  available,
  result,
  onToggle,
}: BrowserImportOptionRowProps) {
  const { t } = useTranslation("settings");
  const label = t(`browserImport.categories.${category}`);

  const issueText = result?.warningCode
    ? t(`browserImport.issues.${result.warningCode}`)
    : null;

  let statusNode: ReactNode = null;
  if (importing && checked) {
    statusNode = (
      <span className="inline-flex items-center gap-1 text-[11px] text-muted">
        <Loader2 aria-hidden="true" className="animate-spin" size={12} />
        {t("browserImport.itemStatus.importing")}
      </span>
    );
  } else if (result && result.status === "imported") {
    statusNode = (
      <span className="inline-flex items-center gap-1 text-[11px] text-success">
        <CheckCircle2 aria-hidden="true" size={12} />
        {result.skippedCount > 0
          ? t("browserImport.itemStatus.importedWithSkipped", {
              count: result.importedCount,
              skipped: result.skippedCount,
            })
          : t("browserImport.itemStatus.imported", { count: result.importedCount })}
      </span>
    );
  } else if (result && (result.status === "unsupported" || result.status === "error")) {
    statusNode = (
      <span
        className={cn(
          "inline-flex items-center gap-1 text-[11px]",
          result.status === "error" ? "text-danger" : "text-warning",
        )}
      >
        <AlertTriangle aria-hidden="true" size={12} />
        {t(`browserImport.itemStatus.${result.status}`)}
      </span>
    );
  } else if (!available) {
    statusNode = (
      <span className="text-[11px] text-muted">{t("browserImport.itemStatus.unavailable")}</span>
    );
  }

  return (
    <div className="px-4 py-3">
      <div className="flex items-center justify-between gap-4">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <span aria-hidden="true" className="shrink-0 text-muted">
            {icon}
          </span>
          <span className="truncate text-xs font-medium text-ink">{label}</span>
          {statusNode ? <span className="ml-auto shrink-0">{statusNode}</span> : null}
        </div>
        <button
          aria-checked={checked}
          aria-label={label}
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/40",
            checked ? "border-accent bg-accent" : "border-border bg-surface",
            disabled ? "cursor-not-allowed opacity-45" : "cursor-pointer",
          )}
          disabled={disabled}
          onClick={() => onToggle(category)}
          role="switch"
          type="button"
        >
          <span
            className={cn(
              "inline-block h-3.5 w-3.5 rounded-full shadow-sm transition-transform",
              checked ? "translate-x-[18px] bg-white" : "translate-x-[2px] bg-muted",
            )}
          />
        </button>
      </div>
      {issueText ? (
        <p className="mt-1.5 pl-7 text-[11px] leading-4 text-warning">{issueText}</p>
      ) : null}
    </div>
  );
}
