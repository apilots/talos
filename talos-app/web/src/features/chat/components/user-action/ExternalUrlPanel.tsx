import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { ExternalInteractionScope } from "./ExternalInteractionScope";

export function ExternalUrlPanel({ params, disabled, error, onSubmit }: {
  params: AppProtocol.ExternalUrlParams;
  disabled: boolean;
  error?: string;
  onSubmit: (response: AppProtocol.ExternalUrlResponse) => void;
}) {
  const { t } = useTranslation("chat");
  return (
    <section aria-label={t("externalInteraction.urlTitle")} className="mt-3 space-y-3 border-l-2 border-warning/55 pl-4" data-user-action="external-url">
      <p className="text-sm font-semibold text-ink">{params.message}</p>
      <ExternalInteractionScope scope={params.scope} />
      <a className="block break-all rounded text-sm text-ink underline focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand" href={params.url} rel="noopener noreferrer" target="_blank">{params.url}</a>
      <p className="text-xs leading-5 text-muted">{t("externalInteraction.urlConsent")}</p>
      <div className="flex flex-wrap gap-2">
        <Button disabled={disabled} onClick={() => onSubmit({ type: "accept" })} type="button">{t("externalInteraction.acceptUrl")}</Button>
        <Button disabled={disabled} onClick={() => onSubmit({ type: "decline" })} type="button" variant="secondary">{t("externalInteraction.decline")}</Button>
        <Button disabled={disabled} onClick={() => onSubmit({ type: "cancelled" })} type="button" variant="ghost">{t("externalInteraction.cancel")}</Button>
      </div>
      {error ? <p className="text-xs text-danger" role="alert">{error}</p> : null}
    </section>
  );
}
