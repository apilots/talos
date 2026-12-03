import type { AgentSummary } from "@talos/sdk-browser";
import { useProductScope } from "@/features/computers";
import { ChatHomeForm } from "./ChatHomePage";

export function AgentChatHome({ agent, executionAvailable, onStarted }: { agent: AgentSummary; executionAvailable: boolean; onStarted: (sessionId: string) => void }) {
  const scope = useProductScope();
  const draftKey = JSON.stringify([scope, agent.agentRef.nodeId, "agent", agent.agentRef.agentId]);
  return <ChatHomeForm canSend={executionAvailable} cloudAvailable={false} draftKey={draftKey} nodeId={agent.agentRef.nodeId} onTargetChange={() => undefined} scope={scope} initialModelSelection={agent.metadata?.modelSelection ?? undefined} agentRef={agent.agentRef} onStarted={onStarted} destination={{ kind: "agent", sessionId: agent.conversationSessionId ?? undefined }} />;
}

