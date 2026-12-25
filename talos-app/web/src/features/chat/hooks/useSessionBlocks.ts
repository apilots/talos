import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { AppProtocol } from "@talos/sdk-browser";

import type { ChatRenderBlock, StreamSessionState } from "@/shared/types/ui";
import { buildBlocksFromHistorySnapshot } from "../stream-events";
import { resolveRowKey, shouldAnimateRow } from "./sessionStreamingLedger";

export function useSessionBlocks({
  sessionId,
  streamState,
  sessionHistory,
}: {
  sessionId: string;
  streamState?: StreamSessionState;
  sessionHistory?: AppProtocol.SessionHistoryResponse;
}) {
  const { t } = useTranslation("chat");
  const waitingResponseTitle = t("waitingResponseTitle");
  const waitingResponseDetail = t("waitingResponseDetail");

  const history = useMemo(() => buildBlocksFromHistorySnapshot(sessionHistory), [sessionHistory]);
  return useMemo(() => {
    return buildSessionBlocks({
      sessionId,
      streamState,
      history,
      waitingResponseDetail,
      waitingResponseTitle,
      stoppingResponseDetail: t("stoppingResponseDetail"),
      stoppingResponseTitle: t("stoppingResponseTitle"),
    });
  }, [
    sessionId,
    streamState,
    history,
    waitingResponseDetail,
    waitingResponseTitle,
    t,
  ]);
}

export function buildSessionBlocks({
  sessionId,
  streamState,
  history,
  waitingResponseDetail,
  waitingResponseTitle,
  stoppingResponseDetail,
  stoppingResponseTitle,
}: {
  sessionId: string;
  streamState?: StreamSessionState;
  history: ReturnType<typeof buildBlocksFromHistorySnapshot>;
  waitingResponseDetail: string;
  waitingResponseTitle: string;
  stoppingResponseDetail: string;
  stoppingResponseTitle: string;
}) {
  const recoveredMessageIds = history.messageIds;
  const recoveredInputItems = history.inputItems;
  const historyBlocks = history.blocks;
  const historyHasActiveMessage = hasHistoryMessage(
    recoveredMessageIds,
    streamState?.activeMessageId,
  );
  const historyHasPendingInput = hasHistoryPendingInput(
    recoveredInputItems,
    streamState?.pendingInput,
  );
  const rowIdentities = streamState?.rowIdentities;
  const resolveUserBlockIdentity = (block: ChatRenderBlock): ChatRenderBlock => {
    if (block.kind !== "user") return block;
    const messageId = block.messageId ?? extractMessageIdFromUserBlockId(block.id, block.turnId);
    const rowKey = resolveRowKey(rowIdentities, {
      messageId,
      fallbackId: block.rowKey ?? block.id,
    });
    const animateEntry = shouldAnimateRow(rowIdentities, rowKey);
    return {
      ...block,
      ...(messageId ? { messageId } : {}),
      rowKey,
      ...(animateEntry ? { animateEntry: true } : {}),
    };
  };

  const historyNoticeIds = new Set(historyBlocks.filter((block) => block.kind === "notice").map((block) => block.id));
  const historyById = new Map(historyBlocks.map((block) => [block.id, block]));
  const liveBlocks = (streamState?.blocks ?? []).map((block) => {
    if (block.kind !== "user") return block;
    const historical = historyById.get(block.id);
    const merged = historical?.kind !== "user" || ((block.automationOrigin || !historical.automationOrigin) && (block.activationMode || !historical.activationMode))
      ? block
      : { ...block,
          ...(!block.automationOrigin && historical.automationOrigin ? { automationOrigin: historical.automationOrigin } : {}),
          ...(!block.activationMode && historical.activationMode ? { activationMode: historical.activationMode } : {}),
        };
    return resolveUserBlockIdentity(merged);
  }).filter((block) =>
    block.kind === "notice"
      ? !historyNoticeIds.has(block.id)
      : !historyHasActiveMessage || Boolean(streamState?.isStreaming),
  );
  const liveBlockIds = new Set(liveBlocks.map((block) => block.id));
  const liveRowKeys = new Set(
    liveBlocks
      .filter((block): block is Extract<ChatRenderBlock, { kind: "user" }> => block.kind === "user")
      .map((block) => block.rowKey ?? block.id),
  );
  const liveHasPendingInput = Boolean(
    streamState?.pendingInput?.serverMessageId &&
      liveBlocks.some(
        (block) =>
          block.kind === "user" &&
          (block.messageId === streamState.pendingInput?.serverMessageId ||
            block.id.endsWith(`-${streamState.pendingInput?.serverMessageId}`)),
      ),
  );
  const pendingInputBlock =
    historyHasPendingInput || liveHasPendingInput ? undefined : createPendingInputBlock(streamState);
  const resolvedHistoryBlocks = historyBlocks
    .map(resolveUserBlockIdentity)
    .filter((block) => {
      if (liveBlockIds.has(block.id)) return false;
      if (block.kind === "user" && block.rowKey && liveRowKeys.has(block.rowKey)) return false;
      return true;
    });
  const nextBlocks = [
    ...resolvedHistoryBlocks,
    ...(pendingInputBlock ? [pendingInputBlock] : []),
    ...liveBlocks,
  ];
  const hasLiveResponse = liveBlocks.some(
    (block) =>
      block.kind === "assistant" ||
      block.kind === "thinking" ||
      block.kind === "tool" ||
      block.kind === "system" ||
      block.kind === "timeline",
  );
  const shouldShowWaitingPlaceholder =
    Boolean(streamState?.isStreaming) &&
    !streamState?.pendingUserAction &&
    !streamState?.error &&
    !hasLiveResponse &&
    streamState?.connectionState !== "cancelling";

  if (shouldShowWaitingPlaceholder) {
    nextBlocks.push({
      id: `status-awaiting-${sessionId}`,
      kind: "status",
      variant: "thinking",
      title: waitingResponseTitle,
      detail: waitingResponseDetail,
      live: true,
    });
  }

  if (streamState?.connectionState === "cancelling") {
    nextBlocks.push({
      id: `status-cancelling-${sessionId}`,
      kind: "status",
      variant: "cancelling",
      title: stoppingResponseTitle,
      detail: stoppingResponseDetail,
      live: true,
    });
  }

  return nextBlocks;
}

function hasHistoryMessage(messageIds: Set<string>, messageId: string | undefined) {
  return Boolean(messageId && messageIds.has(messageId));
}

function hasHistoryPendingInput(
  inputItems: Array<{ messageId: string }>,
  pendingInput: StreamSessionState["pendingInput"],
) {
  if (!pendingInput?.serverMessageId) {
    return false;
  }
  return inputItems.some((item) => item.messageId === pendingInput.serverMessageId);
}

function extractMessageIdFromUserBlockId(blockId: string, turnId?: string): string | undefined {
  if (turnId) {
    const prefix = `user-${turnId}-`;
    if (blockId.startsWith(prefix)) {
      return blockId.slice(prefix.length);
    }
  }
  return undefined;
}

function createPendingInputBlock(
  streamState: StreamSessionState | undefined,
): ChatRenderBlock | undefined {
  const pendingInput = streamState?.pendingInput;
  if (
    pendingInput?.phase !== "accepted" ||
    (!pendingInput.text.trim() && pendingInput.fileIds.length === 0)
  ) {
    return undefined;
  }

  const rowKey = resolveRowKey(streamState?.rowIdentities, {
    clientMessageId: pendingInput.clientMessageId,
    clientRequestId: pendingInput.clientRequestId,
    messageId: pendingInput.serverMessageId,
    fallbackId: pendingInput.rowKey ?? pendingInput.clientMessageId,
  });
  const animateEntry = shouldAnimateRow(streamState?.rowIdentities, rowKey);

  return {
    id: `user-${pendingInput.serverMessageId ?? pendingInput.clientMessageId}`,
    rowKey,
    ...(animateEntry ? { animateEntry: true } : {}),
    ...(pendingInput.serverMessageId ? { messageId: pendingInput.serverMessageId } : {}),
    kind: "user",
    ...(pendingInput.activationMode ? { activationMode: pendingInput.activationMode } : {}),
    text: pendingInput.text,
    fileIds: pendingInput.fileIds,
    live: true,
  };
}
