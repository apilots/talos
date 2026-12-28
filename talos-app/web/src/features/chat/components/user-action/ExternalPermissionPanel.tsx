import type { ExternalPermissionResponse } from "@talos/sdk-browser";
import type { AppProtocol } from "@talos/sdk-core";
import { ChevronUp } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";

interface ExternalPermissionPanelProps {
  permissionBadge?: string;
  params: AppProtocol.ExternalPermissionParams;
  disabled: boolean;
  error?: string;
  onCollapse?: () => void;
  onSubmit: (response: ExternalPermissionResponse) => void;
}

export function ExternalPermissionPanel({
  permissionBadge,
  params,
  disabled,
  error,
  onCollapse,
  onSubmit,
}: ExternalPermissionPanelProps) {
  const { t } = useTranslation("chat");
  const toolTitle = params.subject?.type === "toolCall" ? params.subject.title : null;
  const showToolTitle = Boolean(toolTitle && toolTitle !== params.title && toolTitle !== params.description);

  return (
    <section className="px-5 py-4 space-y-3" data-user-action="external-permission">
      <header className="flex items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="rounded-md border border-border/80 bg-surface px-1.5 py-0.5 text-[11px] font-medium text-muted">
              {permissionBadge ?? t("userActionDock.acpBadge")}
            </span>
            <h3 className="break-words text-[15px] font-semibold leading-snug text-ink">{params.title}</h3>
          </div>
          {params.description && params.description !== params.title ? (
            <p className="max-h-40 overflow-y-auto whitespace-pre-wrap break-words text-xs leading-5 text-muted">
              {params.description}
            </p>
          ) : null}
        </div>
        {onCollapse ? (
          <button
            aria-label={t("userActionDock.collapse")}
            className="inline-flex shrink-0 items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted transition hover:bg-hover hover:text-ink"
            onClick={onCollapse}
            type="button"
          >
            <span>{t("userActionDock.collapse")}</span>
            <ChevronUp size={13} />
          </button>
        ) : null}
      </header>

      {params.subject?.type === "command" ? (
        <div className="overflow-x-auto rounded-xl border border-border/80 bg-background px-3.5 py-2.5 font-mono text-xs leading-5">
          <div className="text-muted">{params.subject.cwd}</div>
          <div className="text-ink">{params.subject.command}</div>
        </div>
      ) : showToolTitle ? (
        <p className="break-words text-xs leading-5 text-muted">{toolTitle}</p>
      ) : null}

      <div className="flex flex-wrap items-center justify-end gap-2 pt-0.5">
        {error ? <p className="mr-auto text-xs text-danger" role="alert">{error}</p> : null}
        <Button
          disabled={disabled}
          onClick={() => onSubmit({ type: "cancelled" })}
          type="button"
          variant="ghost"
        >
          {t("sandboxDecision.cancel")}
        </Button>
        {params.options.map((option) => (
          <Button
            disabled={disabled}
            key={option.id}
            onClick={() => onSubmit({ type: "selectedOption", optionId: option.id })}
            type="button"
            variant={option.kind === "allowOnce" ? "primary" : "secondary"}
          >
            {option.label}
          </Button>
        ))}
      </div>
    </section>
  );
}
