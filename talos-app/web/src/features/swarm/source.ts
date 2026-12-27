import { createContext, useContext } from "react";
import type { AppProtocol } from "@talos/sdk-browser";
import type { SwarmBoardPost, SwarmDraft, SwarmMemberInfo, SwarmSummary } from "./view";

type Session = { coordinatorSessionId: string };
type Target = Session & { swarmId: string };
type Write = { clientRequestId: string };
export type SwarmDecision = { swarmId: string; revision: number; expectedRevision?: AppProtocol.SwarmRevision };
type Revision = Write & Session & SwarmDecision;
type Member = Revision & { memberId: string };
type Summary = { swarm: SwarmSummary };
export type BoardFilters = {
  afterSeq?: number | null;
  beforeSeq?: number | null;
  limit?: number | null;
  sender?: string | null;
  recipient?: string | null;
};

// Inject a scoped adapter only when the selected Computer supports Swarm.
export interface SwarmDataSource {
  nodeId?: string;
  objectiveOnly?: boolean;
  plainBoard?: boolean;
  list(input: Session): Promise<{ swarms: SwarmSummary[]; enabled?: boolean }>;
  get(input: Target): Promise<Summary & { members: SwarmMemberInfo[]; pendingApprovalCount: number }>;
  listBoard(input: Target & BoardFilters): Promise<{ posts: SwarmBoardPost[]; latestSeq: number; hasMore: boolean }>;
  start(input: Session & SwarmDraft & Write): Promise<Summary>;
  resume?(input: Revision & SwarmDraft): Promise<Summary>;
  confirm(input: Revision): Promise<Summary>;
  cancel(input: Revision & { reason?: string | null }): Promise<Summary>;
  messageMember?(input: Member & { message: string }): Promise<{ swarmId: string }>;
  switchMemberModel?(input: Member & { modelSelection: AppProtocol.ModelSelection }): Promise<{ member: SwarmMemberInfo }>;
}

export const SwarmSource = createContext<SwarmDataSource | null>(null);

export function useSwarmAvailable() {
  return useContext(SwarmSource) !== null;
}

export function useSwarmSource() {
  const source = useContext(SwarmSource);
  if (!source) throw new Error("Swarm requires a scoped data source");
  return source;
}
