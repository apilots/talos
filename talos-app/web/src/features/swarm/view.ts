// View data only. The Gateway adapter will map authorized projections to these fields.
import type { AppProtocol } from "@talos/sdk-browser";

export type SwarmStatus = "planning" | "cancelling" | "pendingConfirmation" | "active" | "completed" | "cancelled" | "failed";
export type SwarmMemberRole = "worker" | "verifier" | "integrator";
export type SwarmMemberActivityState = "working" | "waiting" | "pausedApproval" | "pausedQuota" | "pausedAuth" | "removed";
export type SwarmBoardPostKind = "brief" | "update" | "question" | "handoff" | "review" | "landing" | "monitor" | "summary" | "cancel";
export type SwarmBoardPostOutcome = "done" | "approved" | "changesRequested" | "blocked" | "stalled" | "failed";

export interface SwarmDraft {
  title?: string | null;
  objective: string;
  maxConcurrency?: number | null;
  budget?: { maxTotalTokens?: number | null; maxDurationSeconds?: number | null } | null;
}

interface Assignment {
  role: SwarmMemberRole;
  workspaceMode?: "inherit" | "worktree";
  ownedPaths: string[];
  exclusions: string[];
  modelSelection?: AppProtocol.ModelSelection | null;
}

export interface SwarmPlanMemberSpec extends Assignment {
  name: string;
  responsibility: string;
  dependsOn?: string[];
  memberId?: string;
}

interface Milestone {
  swarmId: string;
  title: string;
  objective: string;
  status: SwarmStatus;
  planConfirmed: boolean;
  latestSeq: number;
}

export interface SwarmSummary extends Milestone {
  revision: number;
  expectedRevision?: AppProtocol.SwarmRevision;
  projection?: "task" | "full";
  coordinatorSessionId: string;
  planPreview: (SwarmDraft & {
    members: SwarmPlanMemberSpec[];
    successCriteria: string[];
    costWarning?: string | null;
    rationale?: string | null;
  }) | null;
  maxConcurrency?: number;
  budget: SwarmDraft["budget"];
  coordinatorLastReadSeq: number;
  lastBoardAt: number | null;
  createdAt?: number;
  closedAt: number | null;
}

export interface SwarmCardNotice extends Milestone {
  memberCount: number;
  workingCount: number;
  waitingCount: number;
  pausedApprovalCount: number;
  summary?: string | null;
}

export interface SwarmMemberInfo extends Assignment {
  swarmId: string;
  memberId: string;
  memberName: string;
  revision: number;
  completed: boolean;
  progress?: "pending" | "running" | "completed" | "failed";
  assignmentId?: string;
  availableModels?: { label: string; selection: AppProtocol.ModelSelection }[];
  sessionId: string | null;
  worktreeCheckoutRoot: string | null;
  worktreeBaseRev: string | null;
  landedRev: string | null;
  activityState: SwarmMemberActivityState;
  pauseReason: string | null;
  pendingTurnId: string | null;
  pendingActionId: string | null;
  lastReadSeq: number;
  lastPostSeq: number;
  createdAt?: number;
  removedAt: number | null;
}

export interface SwarmEvidence {
  landing?: {
    authorMember: string;
    sourceRev: string;
    targetRev: string;
    filesChanged: number;
    insertions: number;
    deletions: number;
  } | null;
  checks: { command: string; passed: boolean; summary?: string | null }[];
  commitRev?: string | null;
  touchedPaths: string[];
  skippedChecks: string[];
  openBlockers: string[];
  totalTokens?: number | null;
}

export interface SwarmBoardPost {
  swarmId: string;
  seq: number;
  sender: string;
  recipients: string[];
  kind?: SwarmBoardPostKind;
  outcome: SwarmBoardPostOutcome | null;
  replyToSeq: number | null;
  body: string;
  evidence: SwarmEvidence | null;
  createdAt?: number;
}
