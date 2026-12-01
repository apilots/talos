import type { AppProtocol } from "@talos/sdk-core";
import { ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { ExternalInteractionScope } from "./ExternalInteractionScope";

export function ExternalPermissionPanel({ params, disabled, error, onSubmit }: {
  params: AppProtocol.ExternalPermissionParams;
  disabled: boolean;
  error?: string;
  onSubmit: (response: AppProtocol.ExternalPermissionResponse) => void;
}) {
  const { t } = useTranslation("chat");
  return (
    <section aria-label={params.title} className="mt-3 border-l-2 border-warning/55 pl-4" data-user-action="external-permission">
      <header className="flex items-start gap-2.5">
        <ShieldAlert aria-hidden="true" className="mt-0.5 shrink-0 text-warning" size={16} />
        <div className="min-w-0">
          <p className="text-xs font-medium text-muted">{t("externalPermission.title")}</p>
          <p className="mt-1 text-sm font-semibold text-ink">{params.title}</p>
          {params.description ? <p className="mt-1 whitespace-pre-wrap break-words text-xs leading-5 text-muted">{params.description}</p> : null}
        </div>
      </header>
      <div className="mt-3"><ExternalInteractionScope scope={params.scope} /></div>
      {params.subject ? <PermissionScope subject={params.subject} /> : null}
      <div className="mt-3 flex flex-wrap items-stretch gap-2">
        {params.options.map(option => (
          <Button className="flex-col items-start gap-1 text-left" disabled={disabled} key={option.id}
            onClick={() => onSubmit({ type: "selectedOption", optionId: option.id })} type="button"
            variant={option.kind === "allowOnce" ? "primary" : option.kind === "rejectOnce" || option.kind === "rejectAlways" ? "danger" : "secondary"}>
            <span>{option.label}</span>
            <span className="text-[11px] font-normal opacity-80">{t(`externalPermission.optionKind.${option.kind}`)}</span>
          </Button>
        ))}
        <Button disabled={disabled} onClick={() => onSubmit({ type: "cancelled" })} type="button" variant="ghost">{t("externalPermission.cancel")}</Button>
      </div>
      {error ? <p className="mt-2 text-xs text-danger" role="alert">{error}</p> : null}
    </section>
  );
}

function PermissionScope({ subject }: { subject: AppProtocol.ExternalPermissionSubject }) {
  const { t } = useTranslation("chat");
  return (
    <div className="mt-3 space-y-1 rounded-[var(--radius-control)] bg-surface/90 px-3 py-2 text-xs text-ink">
      <p className="font-medium text-muted">{t("externalPermission.scope")}</p>
      {subject.type === "command" ? (
        <>
          <p className="break-all font-mono text-muted">{subject.cwd}</p>
          <pre className="overflow-auto whitespace-pre-wrap break-words font-mono leading-5">{subject.command}</pre>
          {subject.toolCallId ? <p className="break-all">{t("externalPermission.toolCall", { id: subject.toolCallId })}</p> : null}
          {subject.terminalId ? <p className="break-all">{t("externalPermission.terminal", { id: subject.terminalId })}</p> : null}
        </>
      ) : subject.type === "toolCall" ? (
        <>
          {subject.title ? <p className="whitespace-pre-wrap break-words">{subject.title}</p> : null}
          <p className="break-all">{t("externalPermission.toolCall", { id: subject.callId })}</p>
        </>
      ) : <p className="break-words">{subject.kind}</p>}
    </div>
  );
}
