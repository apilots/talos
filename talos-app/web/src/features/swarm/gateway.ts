import type { AppProtocol } from "@talos/sdk-browser";
import { getTalosClient } from "@/shared/api/client";
import type { SwarmDataSource } from "./source";
import type { SwarmMemberInfo, SwarmSummary } from "./view";

function summary(sessionId: string, task: AppProtocol.SwarmTaskSnapshot): SwarmSummary {
  return {
    swarmId: task.taskId,
    coordinatorSessionId: sessionId,
    revision: task.revision.planRevision,
    expectedRevision: task.revision,
    projection: "task",
    title: task.objective,
    objective: task.objective,
    status: task.status,
    // Finished assignments release reservations. Cancellation can also precede confirmation.
    planConfirmed: task.status === "active" || task.status === "completed" || task.status === "failed"
      || task.status === "cancelling" || (task.status === "cancelled" && task.progress.length > 0),
    planPreview: task.plan && {
      ...task.plan,
      objective: task.objective,
      members: task.plan.members.map(member => ({ ...member, ownedPaths: [], exclusions: [] })),
    },
    latestSeq: task.latestSeq,
    budget: null,
    coordinatorLastReadSeq: 0,
    lastBoardAt: null,
    closedAt: null,
  };
}

function members(task: AppProtocol.SwarmTaskSnapshot): SwarmMemberInfo[] {
  return (task.plan?.members ?? []).map(member => {
    const progress = task.progress.find(item => item.memberId === member.memberId)?.state ?? "pending";
    return {
      swarmId: task.taskId,
      memberId: member.memberId,
      memberName: member.name,
      assignmentId: task.reservations.find(item => item.memberId === member.memberId)?.assignmentId,
      revision: task.revision.planRevision,
      role: member.role,
      progress,
      completed: progress === "completed",
      activityState: progress === "running" ? "working" : "waiting",
      ownedPaths: [], exclusions: [],
      sessionId: null, worktreeCheckoutRoot: null, worktreeBaseRev: null, landedRev: null,
      pauseReason: null, pendingTurnId: null, pendingActionId: null,
      lastReadSeq: 0, lastPostSeq: 0, removedAt: null,
    };
  });
}

export function gatewaySwarmSource(nodeId: string, sessionId: string): SwarmDataSource {
  const api = async () => (await getTalosClient({ nodeId, sessionId })).swarm;
  const decide = async (
    action: "confirm" | "cancel",
    { swarmId, clientRequestId, expectedRevision }: Parameters<SwarmDataSource["confirm"]>[0],
  ) => {
    if (!expectedRevision) throw new Error("Swarm decision requires a displayed revision");
    const task = await (await api()).decide({
      sessionId, decision: { taskId: swarmId, expectedRevision, clientRequestId, action },
    });
    return { swarm: summary(sessionId, task) };
  };
  return {
    nodeId,
    objectiveOnly: true,
    plainBoard: true,
    async list() {
      const { tasks, enabled } = await (await api()).list({ sessionId });
      return { enabled, swarms: enabled ? tasks.map(task => summary(sessionId, task)) : [] };
    },
    async get({ swarmId }) {
      const task = await (await api()).get({ sessionId, taskId: swarmId });
      return { swarm: summary(sessionId, task), members: members(task), pendingApprovalCount: 0 };
    },
    async listBoard({ swarmId, afterSeq = null, beforeSeq = null, limit = null }) {
      const result = await (await api()).listBoard({
        sessionId, taskId: swarmId, page: { afterSeq, beforeSeq, limit },
      });
      return {
        ...result,
        posts: result.posts.map(post => ({
          ...post, swarmId, recipients: [], outcome: null, replyToSeq: null, evidence: null,
        })),
      };
    },
    async start({ objective, clientRequestId }) {
      const task = await (await api()).start({ sessionId, objective, clientRequestId });
      return { swarm: summary(sessionId, task) };
    },
    confirm: input => decide("confirm", input),
    cancel: input => decide("cancel", input),
  };
}
