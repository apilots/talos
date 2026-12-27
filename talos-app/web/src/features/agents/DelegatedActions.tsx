import type { AppProtocol } from "@talos/sdk-core";
import { useContext } from "react";
import { useTranslation } from "react-i18next";
import { UserActionDock, useSubmitUserActionMutation } from "@/features/chat";
import { useActiveTurnQuery } from "@/features/chat/hooks/useChatQueries";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { AgentNames } from "@/shared/i18n/systemNoticeMessage";

export function DelegatedActions({ nodeId, waiting }: { nodeId: string; waiting: AppProtocol.AgentDelegation[] }) {
  const names = useContext(AgentNames);
  const { t } = useTranslation("agents");
  if (!waiting.length) return null;
  return <div className="max-h-[40vh] overflow-y-auto">
    {waiting.flatMap(({ agentId, waitingSessionIds }) => waitingSessionIds?.map(sessionId =>
      <DelegatedAction key={sessionId} nodeId={nodeId} sessionId={sessionId} name={names.get(agentId) ?? t("member")} />
    ) ?? [])}
  </div>;
}

function DelegatedAction({ nodeId, sessionId, name }: { nodeId: string; sessionId: string; name: string }) {
  const { t } = useTranslation("agents");
  const query = useActiveTurnQuery(sessionId, true, nodeId);
  const submit = useSubmitUserActionMutation(sessionId, nodeId);
  const turn = query.data?.activeTurn;
  if (query.isError) return <p role="alert" className="text-xs text-danger">{t("delegationsFailed")}</p>;
  if (!query.isFetchedAfterMount || turn?.identity.sessionId !== sessionId || turn.pendingInput?.type !== "userAction") return null;
  const action = turn.pendingInput.action;
  if (action.state !== "pending" || action.params.type === "dynamicToolResult") return null;
  return <>
    <p className="mb-1 truncate text-xs text-muted">{name} · {t("status.waiting")}</p>
    <UserActionDock action={action} disabled={submit.isPending}
      error={submit.error && submit.variables?.actionId === action.actionId ? userVisibleErrorMessage(submit.error, t("responseFailed")) : undefined}
      onSubmit={response => submit.mutate({ turnId: turn.identity.turnId, actionId: action.actionId, response })} />
  </>;
}
