import { useTranslation } from "react-i18next";
import type { AgentSummary } from "@talos/sdk-browser";
import { useProductScope } from "@/features/computers";
import { ChatHomeForm } from "./ChatHomePage";

export function AgentChatHome({ agent, executionAvailable, onStarted }: { agent: AgentSummary; executionAvailable: boolean; onStarted: (sessionId: string) => void }) {
  const scope = useProductScope();
  const { t } = useTranslation("agents");
  const draftKey = JSON.stringify([scope, agent.agentRef.nodeId, "agent", agent.agentRef.agentId]);
  return <ChatHomeForm placeholder={t("messageAgent", { name: agent.name })} canSend={executionAvailable} cloudAvailable={false} draftKey={draftKey} nodeId={agent.agentRef.nodeId} onTargetChange={() => undefined} scope={scope} initialModelSelection={agent.metadata?.modelSelection ?? undefined} agentRef={agent.agentRef} providerKind={agent.providerKind} onStarted={onStarted} destination={{ kind: "agent", sessionId: agent.conversationSessionId ?? undefined }} />;
}
