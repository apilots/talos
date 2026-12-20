import type { SandboxApprovalDecision } from "@talos/sdk-browser";
import type { AppProtocol } from "@talos/sdk-core";
import { ChevronUp, ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/shared/ui/Button";
import { SessionSendApprovalScope } from "./SessionSendApprovalScope";

interface SandboxApprovalPanelProps {
  params: AppProtocol.SandboxApprovalParams;
  disabled: boolean;
  error?: string;
  onCollapse?: () => void;
  onSubmit: (decision: SandboxApprovalDecision) => void;
}

export function SandboxApprovalPanel({
  params,
  disabled,
  error,
  onCollapse,
  onSubmit,
}: SandboxApprovalPanelProps) {
  const { t } = useTranslation("chat");
  return (
    <section className="px-5 py-4 space-y-3" data-user-action="sandbox-approval">
      <header className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-2.5">
          <span className="mt-0.5 inline-flex size-6 shrink-0 items-center justify-center rounded-lg bg-warning/15 text-warning">
            <ShieldAlert size={14} />
          </span>
          <div className="min-w-0">
            <h3 className="text-[15px] font-semibold leading-snug text-ink">{t("sandboxApprovalTitle")}</h3>
            <p className="mt-0.5 text-xs leading-5 text-muted">
              {t(`sandboxReason.${params.reason}`)}
            </p>
          </div>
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
      <ApprovalScope params={params} />
      <div className="flex flex-wrap items-center justify-end gap-2 pt-0.5">
        {error ? <p className="mr-auto text-xs text-danger" role="alert">{error}</p> : null}
        {params.availableDecisions.map((decision) => (
          <Button
            disabled={disabled}
            key={decision}
            onClick={() => onSubmit(decision)}
            type="button"
            variant={decision === "allowOnce" ? "primary" : decision === "deny" ? "secondary" : "ghost"}
          >
            {t(`sandboxDecision.${decision}`)}
          </Button>
        ))}
      </div>
    </section>
  );
}

function ApprovalScope({ params }: { params: AppProtocol.SandboxApprovalParams }) {
  const presentation = params.presentation;
  switch (presentation.type) {
    case "sessionSend":
      return <SessionSendApprovalScope presentation={presentation} />;
    case "command":
      return (
        <div className="overflow-x-auto rounded-xl border border-border/80 bg-background px-3.5 py-2.5 font-mono text-xs leading-5 text-ink">
          <div className="text-muted">{presentation.cwd}</div>
          <div>{presentation.command}</div>
          {presentation.riskSummary ? (
            <div className="mt-1 font-sans text-warning">{presentation.riskSummary}</div>
          ) : null}
        </div>
      );
    case "fileSystem":
      return (
        <div className="space-y-1 rounded-xl border border-border/80 bg-background px-3.5 py-2.5 font-mono text-xs text-ink">
          {presentation.paths.map((path) => <div className="break-all" key={path}>{path}</div>)}
        </div>
      );
    case "network":
      return (
        <div className="break-all rounded-xl border border-border/80 bg-background px-3.5 py-2.5 font-mono text-xs text-ink">
          {presentation.scope}
        </div>
      );
  }
}
