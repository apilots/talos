import { useState } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { Textarea } from "@/shared/ui/Input";

export function ExternalToolResultPanel({ params, disabled, error, onSubmit }: {
  params: AppProtocol.DynamicToolResultParams;
  disabled: boolean;
  error?: string;
  onSubmit: (result: AppProtocol.DynamicToolResult) => void;
}) {
  const { t } = useTranslation("chat");
  const [output, setOutput] = useState("");
  return <section aria-label={t("externalInteraction.dynamicTitle")} className="mt-3 space-y-3 border-l-2 border-brand/35 pl-4">
    <p className="text-sm font-medium text-ink">{t("externalInteraction.tool", { name: params.toolName })}</p>
    <Textarea aria-label={t("externalInteraction.output")} disabled={disabled} onChange={event => setOutput(event.currentTarget.value)} value={output} />
    <div className="flex flex-wrap gap-2">
      <Button disabled={disabled} onClick={() => onSubmit({ output, success: true })} type="button">{t("externalInteraction.submitSuccess")}</Button>
      <Button disabled={disabled} onClick={() => onSubmit({ output, success: false })} type="button" variant="danger">{t("externalInteraction.submitFailure")}</Button>
    </div>
    {error ? <p className="text-xs text-danger" role="alert">{error}</p> : null}
  </section>;
}
