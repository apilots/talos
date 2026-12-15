import type { AppProtocol } from "@talos/sdk-browser";

export type BadgeTone = "default" | "success" | "warning" | "danger";

export function swarmStatusTone(status: AppProtocol.SwarmStatus): BadgeTone {
  switch (status) {
    case "active":
    case "completed":
      return "success";
    case "pendingConfirmation":
      return "warning";
    case "failed":
      return "danger";
    case "cancelled":
      return "default";
  }
}

export function memberActivityTone(state: AppProtocol.SwarmMemberActivityState): BadgeTone {
  switch (state) {
    case "working":
      return "success";
    case "pausedApproval":
    case "pausedQuota":
      return "warning";
    case "pausedAuth":
      return "danger";
    case "waiting":
    case "removed":
      return "default";
  }
}

export function postOutcomeTone(outcome: AppProtocol.SwarmBoardPostOutcome): BadgeTone {
  switch (outcome) {
    case "done":
    case "approved":
      return "success";
    case "changesRequested":
    case "stalled":
      return "warning";
    case "blocked":
    case "failed":
      return "danger";
  }
}

export function canSwitchMemberModel(state: AppProtocol.SwarmMemberActivityState): boolean {
  return state === "waiting" || state === "pausedQuota";
}

export type MemberGroupKey = "working" | "waiting" | "paused" | "removed";

export function groupSwarmMembers(
  members: ReadonlyArray<AppProtocol.SwarmMemberInfo>,
): Array<{ key: MemberGroupKey; items: AppProtocol.SwarmMemberInfo[] }> {
  const buckets: Record<MemberGroupKey, AppProtocol.SwarmMemberInfo[]> = {
    working: [],
    waiting: [],
    paused: [],
    removed: [],
  };
  for (const member of members) {
    switch (member.activityState) {
      case "working":
        buckets.working.push(member);
        break;
      case "waiting":
        buckets.waiting.push(member);
        break;
      case "pausedApproval":
      case "pausedQuota":
      case "pausedAuth":
        buckets.paused.push(member);
        break;
      case "removed":
        buckets.removed.push(member);
        break;
    }
  }
  return (["working", "waiting", "paused", "removed"] as const)
    .map((key) => ({ key, items: buckets[key] }))
    .filter((group) => group.items.length > 0);
}

export interface SwarmMentionEdge {
  from: string;
  to: string;
  count: number;
  latestSeq: number;
  latestOutcome: AppProtocol.SwarmBoardPostOutcome | null;
}

export function buildSwarmMentionEdges(posts: ReadonlyArray<AppProtocol.SwarmBoardPost>): SwarmMentionEdge[] {
  const edges = new Map<string, SwarmMentionEdge>();
  for (const post of posts) {
    for (const recipient of post.recipients) {
      const target = recipient.replace(/^@/, "");
      if (!target) continue;
      const from = post.sender.replace(/^@/, "");
      const key = `${from}->${target}`;
      const existing = edges.get(key);
      if (existing) {
        existing.count += 1;
        if (post.seq >= existing.latestSeq) {
          existing.latestSeq = post.seq;
          existing.latestOutcome = post.outcome;
        }
      } else {
        edges.set(key, {
          from,
          to: target,
          count: 1,
          latestSeq: post.seq,
          latestOutcome: post.outcome,
        });
      }
    }
  }
  return [...edges.values()].sort((left, right) => right.count - left.count || right.latestSeq - left.latestSeq);
}

export function formatSwarmTimestamp(unixSeconds: number): string {
  return new Intl.DateTimeFormat(undefined, {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  }).format(new Date(unixSeconds * 1000));
}
