import type { AppProtocol } from "@talos/sdk-browser";

export interface RunningMemberItem {
  member: AppProtocol.SwarmMemberInfo;
  snippet: string;
  lastPostSeq: number;
}

export interface CompletionItem {
  name: string;
  role: AppProtocol.SwarmMemberRole;
  done: boolean;
  failedOrBlocked: boolean;
  activityState?: AppProtocol.SwarmMemberActivityState;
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
  role: "coordinator" | AppProtocol.SwarmMemberRole;
  done: boolean;
  activityState?: AppProtocol.SwarmMemberActivityState;
  modelId: string | null;
  lastPostSeq: number;
  ownedPaths: string[];
  snippet: string;
  recentPosts: AppProtocol.SwarmBoardPost[];
}

export interface ThreadGroup {
  key: ThreadGroupKey;
  doneCount: number;
  totalCount: number;
  items: ThreadMemberItem[];
}

function latestMemberPost(
  memberName: string,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
): AppProtocol.SwarmBoardPost | undefined {
  for (let index = boardPosts.length - 1; index >= 0; index -= 1) {
    if (boardPosts[index]?.sender === memberName) return boardPosts[index];
  }
  return undefined;
}

function latestBriefForMember(
  memberName: string,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
): AppProtocol.SwarmBoardPost | undefined {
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

function isMemberDone(
  swarm: AppProtocol.SwarmSummary,
  member: AppProtocol.SwarmMemberInfo | undefined,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
  name: string,
): boolean {
  if (swarm.status === "completed") return true;
  if (member?.activityState === "removed" || Boolean(member?.landedRev)) return true;
  return boardPosts.some(
    (post) =>
      post.sender === name &&
      (post.outcome === "done" || post.outcome === "approved" || post.kind === "landing"),
  );
}

function memberSnippet(
  name: string,
  member: AppProtocol.SwarmMemberInfo | undefined,
  planSpec: AppProtocol.SwarmPlanMemberSpec | undefined,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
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
  swarm: AppProtocol.SwarmSummary,
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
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
  swarm: AppProtocol.SwarmSummary,
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
): CompletionSummary {
  const memberByName = new Map(members.map((member) => [member.memberName, member]));
  const planMembers = swarm.planPreview?.members ?? [];
  const seen = new Set<string>();
  const items: CompletionItem[] = [];

  for (const spec of planMembers) {
    seen.add(spec.name);
    const member = memberByName.get(spec.name);
    const done = isMemberDone(swarm, member, boardPosts, spec.name);
    const latest = latestMemberPost(spec.name, boardPosts);
    const failedOrBlocked =
      !done &&
      (member?.activityState === "pausedAuth" ||
        latest?.outcome === "failed" ||
        latest?.outcome === "blocked" ||
        swarm.status === "failed");
    items.push({
      name: spec.name,
      role: member?.role ?? spec.role,
      done,
      failedOrBlocked,
      activityState: member?.activityState,
      landedRev: member?.landedRev ?? null,
      lastPostSeq: member?.lastPostSeq ?? latest?.seq ?? 0,
      snippet: memberSnippet(spec.name, member, spec, boardPosts),
    });
  }

  for (const member of members) {
    if (seen.has(member.memberName)) continue;
    const done = isMemberDone(swarm, member, boardPosts, member.memberName);
    const latest = latestMemberPost(member.memberName, boardPosts);
    const failedOrBlocked =
      !done &&
      (member.activityState === "pausedAuth" ||
        latest?.outcome === "failed" ||
        latest?.outcome === "blocked" ||
        swarm.status === "failed");
    items.push({
      name: member.memberName,
      role: member.role,
      done,
      failedOrBlocked,
      activityState: member.activityState,
      landedRev: member.landedRev ?? null,
      lastPostSeq: member.lastPostSeq,
      snippet: memberSnippet(member.memberName, member, undefined, boardPosts),
    });
  }

  const doneCount = items.filter((item) => item.done).length;
  return { doneCount, totalCount: items.length, items };
}

export function deriveThreadGroups(
  swarm: AppProtocol.SwarmSummary,
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
  boardPosts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
  rootSession?: AppProtocol.SessionInfo,
): ThreadGroup[] {
  const planByName = new Map(
    (swarm.planPreview?.members ?? []).map((spec) => [spec.name, spec]),
  );
  const memberByName = new Map(members.map((member) => [member.memberName, member]));
  const orderedNames: string[] = [];
  const seen = new Set<string>();

  for (const member of members) {
    seen.add(member.memberName);
    orderedNames.push(member.memberName);
  }
  for (const spec of swarm.planPreview?.members ?? []) {
    if (!seen.has(spec.name)) {
      seen.add(spec.name);
      orderedNames.push(spec.name);
    }
  }

  const buckets: Record<ThreadGroupKey, ThreadMemberItem[]> = {
    coordination: [],
    builders: [],
    review: [],
  };

  const coordinatorPosts = boardPosts.filter((post) => post.sender === "coordinator");
  const lastCoordinatorPost = coordinatorPosts.at(-1);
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
    recentPosts: coordinatorPosts.slice(-3).reverse(),
  });

  for (const name of orderedNames) {
    const member = memberByName.get(name);
    const spec = planByName.get(name);
    const role = member?.role ?? spec?.role ?? "worker";
    const recentPosts = boardPosts.filter((post) => post.sender === name).slice(-3).reverse();
    const item: ThreadMemberItem = {
      name,
      isCoordinator: false,
      role,
      done: isMemberDone(swarm, member, boardPosts, name),
      activityState: member?.activityState,
      modelId: member?.modelSelection?.modelRef.id ?? null,
      lastPostSeq: member?.lastPostSeq ?? recentPosts[0]?.seq ?? 0,
      ownedPaths: member?.ownedPaths ?? spec?.ownedPaths ?? [],
      snippet: memberSnippet(name, member, spec, boardPosts),
      recentPosts,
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
