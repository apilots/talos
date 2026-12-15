import type { AppProtocol } from "@talos/sdk-browser";

export const BOARD_POST_KINDS: ReadonlyArray<AppProtocol.SwarmBoardPostKind> = [
  "brief",
  "update",
  "question",
  "handoff",
  "review",
  "landing",
  "monitor",
  "summary",
  "cancel",
];

export function filterBoardPosts(
  posts: ReadonlyArray<AppProtocol.SwarmBoardPost>,
  searchQuery: string,
  kindFilter: string,
): AppProtocol.SwarmBoardPost[] {
  const query = searchQuery.trim().toLowerCase();
  if (!query && !kindFilter) return [...posts];
  return posts.filter((post) => {
    if (kindFilter && post.kind !== kindFilter) return false;
    if (!query) return true;
    const haystack = [
      `#${post.seq}`,
      post.sender,
      ...post.recipients,
      post.kind,
      post.outcome ?? "",
      post.body,
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(query);
  });
}

function linkifyPlainSegment(segment: string): string {
  // Replace #123 and @member tokens outside inline code/links while leaving emails/headings intact.
  return segment
    .replace(/(^|[\s([{"'.,:;!?])#(\d+)\b/g, "$1[#$2](https://swarm.local/seq/$2)")
    .replace(
      /(^|[\s([{"'.,:;!?])@([a-z0-9][a-z0-9_-]*)\b/gi,
      (_, prefix: string, name: string) =>
        `${prefix}[@${name}](https://swarm.local/member/${encodeURIComponent(name.toLowerCase())})`,
    );
}

export function linkifyBoardMarkdown(body: string): string {
  // Preserve fenced code blocks, inline code, and existing markdown links untouched.
  const tokenPattern = /(```[\s\S]*?```|`[^`]*`|\[[^\]]+\]\([^)]+\)|https?:\/\/\S+)/g;
  let result = "";
  let lastIndex = 0;
  for (const match of body.matchAll(tokenPattern)) {
    const index = match.index ?? 0;
    if (index > lastIndex) {
      result += linkifyPlainSegment(body.slice(lastIndex, index));
    }
    result += match[0];
    lastIndex = index + match[0].length;
  }
  if (lastIndex < body.length) {
    result += linkifyPlainSegment(body.slice(lastIndex));
  }
  return result;
}

export function extractReferencedSeqs(
  body: string,
  excludeSeqs: ReadonlyArray<number> = [],
): number[] {
  const excluded = new Set(excludeSeqs);
  const seen = new Set<number>();
  const refs: number[] = [];
  const tokenPattern = /(```[\s\S]*?```|`[^`]*`|\[[^\]]+\]\([^)]+\)|https?:\/\/\S+)/g;
  const plain = body.replace(tokenPattern, " ");
  for (const match of plain.matchAll(/(?:^|[\s([{"'.,:;!?])#(\d+)\b/g)) {
    const seq = Number.parseInt(match[1] ?? "", 10);
    if (Number.isFinite(seq) && seq > 0 && !excluded.has(seq) && !seen.has(seq)) {
      seen.add(seq);
      refs.push(seq);
    }
  }
  return refs;
}

export type SwarmLinkTarget =
  | { kind: "seq"; seq: number }
  | { kind: "member"; memberName: string };

export function parseSwarmLink(href: string): SwarmLinkTarget | null {
  if (href.startsWith("https://swarm.local/seq/")) {
    const seq = Number.parseInt(href.slice("https://swarm.local/seq/".length), 10);
    if (Number.isFinite(seq) && seq > 0) return { kind: "seq", seq };
    return null;
  }
  if (href.startsWith("https://swarm.local/member/")) {
    const memberName = decodeURIComponent(href.slice("https://swarm.local/member/".length));
    if (memberName) return { kind: "member", memberName };
    return null;
  }
  return null;
}
