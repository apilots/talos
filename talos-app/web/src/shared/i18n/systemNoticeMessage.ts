import { createContext } from "react";
import type { AppProtocol } from "@talos/sdk-core";
import { apiErrorMessage } from "./apiErrorMessage";
import { i18n } from "./setup";

export type AgentContact = { requestId: string; peerId: string; date?: Date };

export const AgentConversationContext = createContext<{
  agentId: string;
  openExchange: (contact: AgentContact, trigger: HTMLButtonElement) => void;
} | undefined>(undefined);

export const AgentNames = createContext<ReadonlyMap<string, string>>(new Map());

/** Localize retained structured notices on every render, including history replay. */
export function systemNoticeMessage(notice: AppProtocol.AgentSystemNotice, agentNames?: ReadonlyMap<string, string>): string {
  const content = notice.content;
  switch (content.type) {
    case "steeringWithdrawn": return i18n.t("chat:steeringWithdrawn");
    case "text": return content.data;
    case "primaryOutcome": {
      const { kind, agentIds, text, error } = content.data;
      if (error) return apiErrorMessage(error);
      if (kind === "stopped") return i18n.t("agents:workStopped");
      if (kind === "reply" && text) return text;
      const names = agentIds.map(id => agentNames?.get(id) ?? id).join(", ");
      if (!names) return i18n.t("agents:status.working");
      return i18n.t(kind === "activity" ? "agents:peerActivity" : "agents:delegatedWork", { names });
    }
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
