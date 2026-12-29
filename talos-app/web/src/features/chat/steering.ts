import type { AgentMessage, TimelineEvent } from "@talos/sdk-core";
import type { ChatRenderBlock, ChatUserInput } from "@/shared/types/ui";
import { activationModeFromContent } from "./session-input";
import { isWorktreeContinuation } from "./session-input-history";

export function messageUserInput(message: AgentMessage): ChatUserInput {
  // The host resumes the existing request after a verified checkout change.
  if (isWorktreeContinuation(message)) {
    return { text: "", fileIds: [] };
  }
  const text: string[] = [];
  const fileIds: string[] = [];
  for (const block of message.blocks) {
    if (block.content.type !== "userContent") {
      continue;
    }
    const content = block.content.data;
    if (content.type === "text") {
      text.push(content.text);
    } else if (content.type === "file") {
      fileIds.push(content.fileId);
    }
  }
  const activationMode = activationModeFromContent(message.blocks.flatMap((block) => block.content.type === "userContent" ? [block.content.data] : []));
  return { text: text.join("\n"), fileIds, ...(activationMode ? { activationMode } : {}) };
}

export function visibleNotice({ event }: TimelineEvent) {
  return event.type === "systemNotice" && event.data.notice.content.type !== "steeringWithdrawn";
}

export function steeringBlocks(sessionId: string, pending: AgentMessage[] | undefined, ended: boolean): ChatRenderBlock[] {
  return (pending ?? []).map((message) => ({
    kind: "user",
    id: `user-${message.turnId}-${message.messageId}`,
    turnId: message.turnId,
    messageId: message.messageId,
    createdAt: message.createdAt,
    steering: { sessionId, status: ended ? "undelivered" : "pending" },
    ...messageUserInput(message),
    live: false,
  }));
}
