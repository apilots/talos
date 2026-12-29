import { useState } from "react";
import type { BrowserImportResult } from "@talos/sdk-app-server/desktop";
import { useTranslation } from "react-i18next";

import { cn } from "@/shared/lib/cn";
import { BrowserImportDialog } from "./BrowserImportDialog";
import { isBrowserImportAvailable } from "./browserImportApi";

interface BrowserImportButtonProps {
  className?: string;
  disabled?: boolean;
  onImported?: (result: BrowserImportResult) => void;
}

export function BrowserImportButton({
  className,
  disabled = false,
  onImported,
}: BrowserImportButtonProps) {
  const { t } = useTranslation("settings");
  const [open, setOpen] = useState(false);

  if (!isBrowserImportAvailable()) {
    return null;
  }

  return (
    <>
      <button
        className={cn(
          "h-8 rounded-[10px] border border-border bg-transparent px-3 text-xs font-medium text-ink transition hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand/40 disabled:cursor-not-allowed disabled:opacity-50",
          className,
        )}
        disabled={disabled}
        onClick={() => setOpen(true)}
        type="button"
      >
        {t("browserImport.trigger")}
      </button>
      <BrowserImportDialog onImported={onImported} onOpenChange={setOpen} open={open} />
    </>
  );
}
