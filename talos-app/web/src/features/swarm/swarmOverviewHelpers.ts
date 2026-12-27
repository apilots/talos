import type { SwarmBoardPost, SwarmMemberActivityState, SwarmMemberInfo, SwarmMemberRole, SwarmPlanMemberSpec, SwarmSummary } from "./view";
import type { AppProtocol } from "@talos/sdk-browser";

export interface RunningMemberItem {
  member: SwarmMemberInfo;
  snippet: string;
  lastPostSeq: number;
}

export interface CompletionItem {
  name: string;
  role: SwarmMemberRole;
  done: boolean;
  failedOrBlocked: boolean;
  activityState?: SwarmMemberActivityState;
  landedRev: string | null;
  lastPostSeq: number;
  snippet: string;
}

export interface CompletionSummary {
  doneCount: number;
  totalCount: number;
  items: CompletionItem[];
}

type ThreadGroupKey = "coordination" | "builders" | "review";

export interface ThreadMemberItem {
  name: string;
  isCoordinator: boolean;
  role: "coordinator" | SwarmMemberRole;
  done: boolean;
  activityState?: SwarmMemberActivityState;
  modelId: string | null;
  lastPostSeq: number;
  ownedPaths: string[];
  snippet: string;
}

export interface ThreadGroup {
  key: ThreadGroupKey;
  doneCount: number;
  totalCount: number;
  items: ThreadMemberItem[];
}

function latestMemberPost(
  memberName: string,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
): SwarmBoardPost | undefined {
  for (let index = boardPosts.length - 1; index >= 0; index -= 1) {
    if (boardPosts[index]?.sender === memberName) return boardPosts[index];
  }
  return undefined;
}

function latestBriefForMember(
  memberName: string,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
): SwarmBoardPost | undefined {
  for (let index = boardPosts.length - 1; index >= 0; index -= 1) {
    const post = boardPosts[index];
    if (
      post &&
      post.kind === "brief" &&
      post.recipients.some((recipient) => recipient.replace(/^@/, "") === memberName)
    ) {
      return post;
    }
  }
  return undefined;
}

function memberSnippet(
  name: string,
  member: SwarmMemberInfo | undefined,
  planSpec: SwarmPlanMemberSpec | undefined,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
): string {
  const latestPost = latestMemberPost(name, boardPosts);
  if (latestPost?.body.trim()) return latestPost.body.trim();
  if (member?.pauseReason?.trim()) return member.pauseReason.trim();
  if (planSpec?.responsibility?.trim()) return planSpec.responsibility.trim();
  const brief = latestBriefForMember(name, boardPosts);
  if (brief?.body.trim()) return brief.body.trim();
  return member?.ownedPaths.join(", ") ?? "";
}

export function deriveRunningMembers(
  swarm: SwarmSummary,
  members: ReadonlyArray<SwarmMemberInfo>,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
): RunningMemberItem[] {
  const planByName = new Map(
    (swarm.planPreview?.members ?? []).map((spec) => [spec.name, spec]),
  );
  return members
    .filter((member) => member.activityState === "working")
    .map((member) => {
      const planSpec = planByName.get(member.memberName);
      return {
        member,
        snippet: memberSnippet(member.memberName, member, planSpec, boardPosts),
        lastPostSeq: member.lastPostSeq,
      };
    });
}

export function deriveCompletionSummary(
  swarm: SwarmSummary,
  members: ReadonlyArray<SwarmMemberInfo>,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
): CompletionSummary {
  const planByName = new Map(
    (swarm.planPreview?.members ?? []).map((spec) => [spec.name, spec]),
  );
  const memberByName = new Map(members.map((member) => [member.memberName, member]));
  const orderedNames = [...new Set([...planByName.keys(), ...memberByName.keys()])];

  const items: CompletionItem[] = orderedNames.map((name) => {
    const member = memberByName.get(name);
    const spec = planByName.get(name);
    const done = member?.completed ?? false;
    const latest = latestMemberPost(name, boardPosts);
    const failedOrBlocked =
      !done &&
      (member?.activityState === "pausedAuth" ||
        latest?.outcome === "failed" ||
        latest?.outcome === "blocked" ||
        (member?.progress ? member.progress === "failed" : swarm.status === "failed"));
    return {
      name,
      role: member?.role ?? spec?.role ?? "worker",
      done,
      failedOrBlocked,
      activityState: member?.activityState,
      landedRev: member?.landedRev ?? null,
      lastPostSeq: member?.lastPostSeq ?? latest?.seq ?? 0,
      snippet: memberSnippet(name, member, spec, boardPosts),
    };
  });

  const doneCount = items.filter((item) => item.done).length;
  return { doneCount, totalCount: items.length, items };
}

export function deriveThreadGroups(
  swarm: SwarmSummary,
  members: ReadonlyArray<SwarmMemberInfo>,
  boardPosts: ReadonlyArray<SwarmBoardPost>,
  rootSession?: AppProtocol.SessionInfo,
): ThreadGroup[] {
  const planByName = new Map(
    (swarm.planPreview?.members ?? []).map((spec) => [spec.name, spec]),
  );
  const memberByName = new Map(members.map((member) => [member.memberName, member]));
  const orderedNames = [...new Set([...memberByName.keys(), ...planByName.keys()])];

  const buckets: Record<ThreadGroupKey, ThreadMemberItem[]> = {
    coordination: [],
    builders: [],
    review: [],
  };

  const lastCoordinatorPost = latestMemberPost("coordinator", boardPosts);
  buckets.coordination.push({
    name: "coordinator",
    isCoordinator: true,
    role: "coordinator",
    done: swarm.status === "completed",
    activityState: swarm.status === "active" || swarm.status === "pendingConfirmation" ? "working" : "waiting",
    modelId: rootSession?.modelSelection?.modelRef.id ?? null,
    lastPostSeq: lastCoordinatorPost?.seq ?? swarm.coordinatorLastReadSeq,
    ownedPaths: [],
    snippet: lastCoordinatorPost?.body.trim() || swarm.objective,
  });

  for (const name of orderedNames) {
    const member = memberByName.get(name);
    const spec = planByName.get(name);
    const role = member?.role ?? spec?.role ?? "worker";
    const item: ThreadMemberItem = {
      name,
      isCoordinator: false,
      role,
      done: member?.completed ?? false,
      activityState: member?.activityState,
      modelId: member?.modelSelection?.modelRef.id ?? null,
      lastPostSeq: member?.lastPostSeq ?? latestMemberPost(name, boardPosts)?.seq ?? 0,
      ownedPaths: member?.ownedPaths ?? spec?.ownedPaths ?? [],
      snippet: memberSnippet(name, member, spec, boardPosts),
    };
    if (role === "integrator") buckets.coordination.push(item);
    else if (role === "verifier") buckets.review.push(item);
    else buckets.builders.push(item);
  }

  return (["coordination", "builders", "review"] as const)
    .map((key) => {
      const items = buckets[key];
      const doneCount = items.filter((item) => item.done).length;
      return { key, doneCount, totalCount: items.length, items };
    })
    .filter((group) => group.items.length > 0);
}
