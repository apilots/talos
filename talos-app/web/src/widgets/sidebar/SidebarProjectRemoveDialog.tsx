import { overlayClasses } from "@/shared/ui/overlayStyles";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { apiErrorMessage, userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { createPortal } from "react-dom";
import { X } from "lucide-react";

import { Button } from "@/shared/ui/Button";

interface SidebarProjectRemoveDialogProps {
  projectName: string;
  removing: boolean;
  onClose: () => void;
  onRemove: () => Promise<void> | void;
}

export function SidebarProjectRemoveDialog({
  projectName,
  removing,
  onClose,
  onRemove,
}: SidebarProjectRemoveDialogProps) {
  const { t } = useTranslation(["sidebar", "common", "errors"]);
  const [error, setError] = useState<ReturnType<typeof userVisibleError> | "unconfirmed" | null>(null);

  async function submitRemove() {
    if (removing) {
      return;
    }
    setError(null);
    try {
      await onRemove();
    } catch (submitError) {
      setError(isServiceUnavailable(submitError) ? "unconfirmed" : userVisibleError(submitError, ""));
    }
  }

  return createPortal(
    <div className={`fixed inset-0 z-[1000] flex items-center justify-center px-4 ${overlayClasses.tint}`}>
      <div className="absolute inset-0" onClick={removing ? undefined : onClose} role="presentation" />
      <div role="dialog" aria-modal="true" aria-labelledby="remove-project-title" className="relative z-10 w-[min(560px,calc(100vw-32px))] rounded-[var(--radius-panel)] border border-border bg-card p-6 shadow-panel">
        <div className="flex items-start justify-between gap-4">
          <div>
            <h2 id="remove-project-title" className="text-2xl font-semibold tracking-normal text-ink">{t("removeProjectTitle", { name: projectName })}</h2>
            <p className="mt-3 max-w-[29rem] text-lg leading-8 text-muted">
              {t("removeProjectDescription")}
            </p>
          </div>
          <button
            aria-label={t("common:close")}
            className="flex size-8 items-center justify-center rounded-[var(--radius-control)] text-muted transition hover:bg-hover hover:text-ink focus:outline-none focus-visible:ring-2 focus-visible:ring-brand/30"
            disabled={removing}
            onClick={onClose}
            type="button"
          >
            <X aria-hidden="true" size={18} />
          </button>
        </div>
        {error ? (
          <div role="alert" className="mt-4 rounded-[var(--radius-control)] border border-danger/20 bg-danger/5 px-3 py-2 text-sm text-danger">
            {error === "unconfirmed" ? t("removeProjectUnconfirmed") : (
              <>{t("removeProjectFailed")} {apiErrorMessage(error)}</>
            )}
          </div>
        ) : null}
        <div className="mt-7 flex justify-end gap-4">
          <Button className="min-w-24" disabled={removing} onClick={onClose} type="button" variant="ghost">
            {t("common:cancel")}
          </Button>
          <Button className="min-w-28" variant="danger" disabled={removing} onClick={() => void submitRemove()} type="button">
            {error ? t("common:retryNow") : t("removeProject")}
          </Button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
