import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

type SessionSendPresentation = Extract<AppProtocol.SandboxApprovalPresentation, { type: "sessionSend" }>;

export function SessionSendApprovalScope({ presentation }: { presentation: SessionSendPresentation }) {
  const { t } = useTranslation("chat");
  const { input } = presentation;
  return (
    <div className="space-y-3 rounded-xl border border-border/80 bg-background px-3.5 py-2.5 text-xs leading-5 text-ink">
      <dl className="space-y-2">
        <div>
          <dt className="text-muted">{t("sessionSendApproval.target")}</dt>
          <dd className="break-all font-mono">{presentation.sessionId}</dd>
        </div>
        {input.type === "forward" ? (
          <>
            <div>
              <dt className="text-muted">{t("sessionSendApproval.sourceSession")}</dt>
              <dd className="break-all font-mono">{input.turn.sessionId}</dd>
            </div>
            <div>
              <dt className="text-muted">{t("sessionSendApproval.sourceTurn")}</dt>
              <dd className="break-all font-mono">{input.turn.turnId}</dd>
            </div>
            <div>
              <dt className="text-muted">{t("sessionSendApproval.messageId")}</dt>
              <dd className="break-all font-mono">{input.messageId}</dd>
            </div>
          </>
        ) : (
          <div>
            <dt className="text-muted">{t("sessionSendApproval.message")}</dt>
            <dd className="max-h-64 overflow-y-auto whitespace-pre-wrap break-words font-mono">{input.text}</dd>
          </div>
        )}
      </dl>
      <p className="text-muted">{t("sessionSendApproval.attribution")}</p>
    </div>
  );
}
