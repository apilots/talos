import { AlertCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";

/** Directory failures are not evidence that a Computer no longer exists. */
export function ComputerDirectoryError({ error, onRetry, pending, compact = false }: {
  error: unknown;
  onRetry: () => void;
  pending?: boolean;
  compact?: boolean;
}) {
  const { t } = useTranslation(["computers", "common"]);
  const message = isServiceUnavailable(error)
    ? t("computers:networkError")
    : userVisibleErrorMessage(error, t("computers:loadError"));
  if (compact) {
    const retryLabel = t("common:retryNow");
    return (
      <div role="alert" className="group relative text-danger">
        <button
          type="button"
          title={message}
          aria-label={`${message} ${retryLabel}`}
          disabled={pending}
          onClick={onRetry}
          className="flex size-10 items-center justify-center rounded-xl hover:bg-hover focus-visible:outline focus-visible:outline-2"
        >
          <AlertCircle size={20} aria-hidden="true" />
        </button>
        <div
          aria-hidden="true"
          className="pointer-events-none absolute left-full top-1/2 z-50 ml-2 hidden w-64 -translate-y-1/2 rounded-xl border border-border bg-card px-3 py-2 text-left text-xs shadow-panel group-hover:block group-focus-within:block"
        >
          <p className="font-medium text-ink">{message}</p>
          <p className="mt-1 text-muted">{retryLabel}</p>
        </div>
      </div>
    );
  }
  return (
    <div role="alert" className="cmp-notice text-sm text-danger">
      <span>{message}</span>
      <button
        type="button"
        disabled={pending}
        onClick={onRetry}
        className="ml-2 underline disabled:opacity-50"
      >
        {t("common:retryNow")}
      </button>
    </div>
  );
}
