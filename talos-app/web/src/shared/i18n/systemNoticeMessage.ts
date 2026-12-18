import type { AppProtocol } from "@talos/sdk-core";
import { apiErrorMessage } from "./apiErrorMessage";
import { i18n } from "./setup";

/** Localize retained structured notices on every render, including history replay. */
export function systemNoticeMessage(notice: AppProtocol.AgentSystemNotice): string {
  const content = notice.content;
  switch (content.type) {
    case "text": return content.data;
    case "error": return apiErrorMessage(content.data);
    case "gitPlacement": return gitPlacementMessage(content.data);
    case "promptWarning": {
      const { warning, message } = content.data;
      return i18n.t(`chat:promptWarning.${warning.type}`, {
        ...warning,
        ...("file" in warning ? { file: `${warning.file.toUpperCase()}.md` } : {}),
        defaultValue: message,
      });
    }
    case "swarmCard": {
      const card = content.data;
      return i18n.t("swarm:card.noticeSummary", {
        title: card.title,
        status: i18n.t(`swarm:status.${card.status}`),
        members: card.memberCount,
      });
    }
  }
}

function gitPlacementMessage({ action, status }: AppProtocol.GitPlacementNotice): string {
  switch (status.kind) {
    case "started": return i18n.t(`chat:gitPlacement.${action}Started`);
    case "succeeded": return i18n.t(`chat:gitPlacement.${action}Succeeded`, {
      branch: status.branch, checkout: status.checkout,
    });
    case "failed": return apiErrorMessage(status.error);
  }
}
