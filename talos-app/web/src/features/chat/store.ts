import type { StreamSessionState } from "@/shared/types/ui";
import {
  appendTimelineItemTextInStream,
  commitTimelineAssistantTextInStream,
  replaceTimelineItemInStream,
  setTimelineLiveInStream,
  setTurnMetricsInStream,
  updateTimelineToolInStream,
  upsertTimelineItemInStream,
} from "./timeline-state";
import { bindUserInputMetadata } from "./automation-runtime";
import type { ChatSlice, ChatSliceSetter } from "./store.types";
import { createBatchedChatSetter } from "./store-batch";

export type { ChatSlice, ChatSliceSetter } from "./store.types";

function ensureStreamState(state: Pick<ChatSlice, "streams">, sessionId: string): StreamSessionState {
  return (
    state.streams[sessionId] ?? {
      isStreaming: false,
      connectionState: "idle",
      blocks: [],
    }
  );
}

function updateStream(
  set: ChatSliceSetter,
  sessionId: string,
  update: (stream: StreamSessionState) => StreamSessionState,
): void {
  set((state) => {
    const next = update(ensureStreamState(state, sessionId));
    // History reconciliation and command errors can settle a Turn without a terminal event.
    const settled = !next.isStreaming && (next.showReconnectControls || next.reconnectAttempt !== undefined);
    const stream = settled ? { ...next, showReconnectControls: false, reconnectAttempt: undefined } : next;
    return { streams: { ...state.streams, [sessionId]: stream } };
  });
}

export function createChatSlice(commit: ChatSliceSetter): ChatSlice {
  const set = createBatchedChatSetter(commit);
  return {
    sessionAliases: {},
    transientStatuses: {},
    streams: {},
    renameSessionLocal: (sessionId, title) =>
      set((state) => ({
        sessionAliases: {
          ...state.sessionAliases,
          [sessionId]: title,
        },
      })),
    deleteSessionAlias: (sessionId) =>
      set((state) => {
        const aliases = { ...state.sessionAliases };
        delete aliases[sessionId];
        return { sessionAliases: aliases };
      }),
    setSessionStatus: (sessionId, status) =>
      set((state) => {
        const next = { ...state.transientStatuses };
        if (!status) {
          delete next[sessionId];
        } else {
          next[sessionId] = status;
        }
        return { transientStatuses: next };
      }),
    resetStream: (sessionId, options) =>
      updateStream(set, sessionId, (stream) => {
        const nextGeneration = options?.historyGeneration ?? stream.historyGeneration;
        const keepIdentities = !options?.clearIdentities && stream.rowIdentities !== undefined;
        return {
          isStreaming: false,
          connectionState: "idle",
          blocks: [],
          ...(nextGeneration !== undefined ? { historyGeneration: nextGeneration } : {}),
          ...(!options?.clearIdentities && stream.serverHistoryGeneration !== undefined ? { serverHistoryGeneration: stream.serverHistoryGeneration } : {}),
          ...(keepIdentities ? { rowIdentities: stream.rowIdentities } : {}),
          ...(stream.observationConnected ? { observationConnected: true } : {}),
        };
      }),
    resetLiveResponse: (sessionId, options) =>
      updateStream(set, sessionId, (stream) => ({
        ...stream,
        isStreaming: false,
        connectionState: "idle",
        blocks: options?.clearNotices ? [] : stream.blocks.filter((block) => block.kind === "notice"),
        turnMetrics: undefined,
        activeMessageId: undefined,
        pendingUserAction: undefined,
        error: undefined,
      })),
    restoreTurnContent: (sessionId, blocks, metrics) => updateStream(set, sessionId, (stream) => {
      const ids = new Set(blocks.map((block) => block.id));
      return { ...stream, blocks: [...stream.blocks.filter((block) => block.kind === "notice" && !ids.has(block.id)), ...bindUserInputMetadata(stream, blocks)], turnMetrics: metrics };
    }),
    upsertNotice: (sessionId, eventId, notice) => updateStream(set, sessionId, (stream) => ({
      ...stream,
      blocks: [...stream.blocks.filter((block) => block.id !== `notice-${eventId}`), { id: `notice-${eventId}`, kind: "notice", notice, live: false }],
    })),
    upsertUserInputBlock: (sessionId, turnId, messageId, input) =>
      updateStream(set, sessionId, (stream) => {
        const blocks = [...stream.blocks];
        const id = `user-${turnId}-${messageId}`;
        const index = blocks.findIndex((block) => block.id === id && block.kind === "user");
        const current = blocks[index];
        if (current?.kind === "user") {
          blocks[index] = { ...current, messageId, ...input, live: false };
        } else {
          blocks.push({ id, kind: "user", turnId, messageId, ...input, live: false });
        }
        return { ...stream, blocks: bindUserInputMetadata(stream, blocks) };
      }),
    setPendingInput: (sessionId, pendingInput) =>
      updateStream(set, sessionId, (stream) => ({
        ...stream, pendingInput, blocks: bindUserInputMetadata({ ...stream, pendingInput }, stream.blocks),
      })),
    upsertTimelineItem: (sessionId, turnId, item) =>
      updateStream(set, sessionId, (stream) =>
        upsertTimelineItemInStream(stream, sessionId, turnId, item),
      ),
    replaceTimelineItem: (sessionId, turnId, item) =>
      updateStream(set, sessionId, (stream) =>
        replaceTimelineItemInStream(stream, sessionId, turnId, item),
      ),
    appendTimelineItemText: (sessionId, turnId, sourceItem, chunk, sequence) =>
      updateStream(set, sessionId, (stream) =>
        appendTimelineItemTextInStream(stream, sessionId, turnId, sourceItem, chunk, sequence),
      ),
    commitTimelineAssistantText: (sessionId, turnId, itemId, phase) =>
      updateStream(set, sessionId, (stream) =>
        commitTimelineAssistantTextInStream(stream, sessionId, turnId, itemId, phase),
      ),
    updateTimelineTool: (sessionId, turnId, itemId, payload) =>
      updateStream(set, sessionId, (stream) =>
        updateTimelineToolInStream(stream, sessionId, turnId, itemId, payload),
      ),
    setTimelineLive: (sessionId, live) =>
      updateStream(set, sessionId, (stream) => setTimelineLiveInStream(stream, live)),
    setTurnMetrics: (sessionId, turnId, metrics) =>
      updateStream(set, sessionId, (stream) =>
        setTurnMetricsInStream(stream, sessionId, turnId, metrics),
      ),
    setPendingUserAction: (sessionId, pendingUserAction) =>
      updateStream(set, sessionId, (stream) => ({ ...stream, pendingUserAction })),
    setStreamError: (sessionId, error) =>
      updateStream(set, sessionId, (stream) => error
        ? { ...stream, error, isStreaming: false, connectionState: "idle" }
        : { ...stream, error: undefined },
      ),
    setStreamMeta: (sessionId, meta) =>
      updateStream(set, sessionId, (stream) => {
        const next = { ...stream, ...meta };
        const turnChanged = meta.activeTurnId && meta.activeTurnId !== stream.activeTurnId;
        // Current metrics belong to one Turn; retained history blocks keep theirs.
        if (turnChanged) next.turnMetrics = undefined;
        if (meta.automationInput || turnChanged) next.blocks = bindUserInputMetadata(next, next.blocks);
        return next;
      }),
  };
}
