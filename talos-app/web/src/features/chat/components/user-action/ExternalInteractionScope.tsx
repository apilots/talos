import type { AppProtocol } from "@talos/sdk-core";
import { useTranslation } from "react-i18next";

export function ExternalInteractionScope({ scope }: { scope: AppProtocol.ExternalInteractionScope }) {
  const { t } = useTranslation("chat");
  return <div className="space-y-1 break-all text-xs text-muted">
    <p>{t(scope.type === "session" ? "externalInteraction.session" : "externalInteraction.operation", { id: scope.type === "session" ? scope.sessionId : scope.operationId })}</p>
    {scope.type === "session" && scope.toolCallId ? <p>{t("externalInteraction.toolCall", { id: scope.toolCallId })}</p> : null}
  </div>;
}
