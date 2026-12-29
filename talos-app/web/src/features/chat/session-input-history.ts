import type { AppProtocol } from "@talos/sdk-browser";
import type { PendingInput, SessionInputHistory, SessionInputHistoryItem } from "@/shared/types/ui";

// Host continuations reference the original user message. They are not new input.
export function isWorktreeContinuation(message: { turnId: string; messageId: string }) {
  return message.turnId.startsWith("turn_switch_") && message.messageId === `msg_${message.turnId.slice(5)}`;
}

// Only the runtime can assign this message ID. Keep reports in the transcript.
export function isSubagentReport(message: { messageId: string }) {
  return message.messageId.startsWith("msg_subagent_report_");
}

export function buildSessionInputHistory(
  history: AppProtocol.SessionHistoryResponse | undefined,
  pendingInput: PendingInput | undefined,
): SessionInputHistory {
  const committed: SessionInputHistoryItem[] = [];

  let itemIndex = 0;
  (history?.data ?? []).forEach((turn) => {
    turn.result.result.messages.forEach((message) => {
      if (message.role !== "user" || isWorktreeContinuation(message) || isSubagentReport(message)) {
        return;
      }
      const text: string[] = [];
      const fileIds: string[] = [];
      message.blocks.forEach((block) => {
        if (block.content.type !== "userContent") {
          return;
        }
        if (block.content.data.type === "text") {
          text.push(block.content.data.text);
        } else if (block.content.data.type === "file") {
          fileIds.push(block.content.data.fileId);
        }
      });
      if (text.length > 0 || fileIds.length > 0) {
        committed.push({
          messageId: message.messageId,
          itemIndex,
          text: text.join("\n"),
          fileIds,
        });
        itemIndex += 1;
      }
    });
  });

  return {
    committed,
    pendingInput,
  };
}

export function sessionInputHistoryHasMessage(
  inputHistory: SessionInputHistory,
  messageId: string | undefined,
) {
  if (!messageId) {
    return false;
  }
  return inputHistory.committed.some((item) => item.messageId === messageId);
}
