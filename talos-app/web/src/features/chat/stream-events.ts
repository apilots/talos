import { isSubagentReport } from "./session-input-history";
import { messageUserInput, steeringBlocks, visibleNotice } from "./steering";
import type {
  ActiveTurnSnapshot,
  AgentAssistantTextPhase,
  AgentMessage,
  AgentTurnFailed,
  AgentMessageBlock,
  AgentMessageBlockContent,
  AgentMessageBlockDeltaContent,
  AgentRunMetrics,
  PendingUserAction,
  SessionHistoryResponse,
  SessionHistoryTurn,
  AgentRunResult,
  TimelineActiveTurn,
  TimelineEvent,
} from "@talos/sdk-core";
import { batchChatUpdates, chatBatchState } from "./store-batch";
import { primaryProgress } from "./primary-progress";
import { LiveTurnProjection } from "./live-turn-projection";
import { decodeApiError, parseTimelineEvent } from "@talos/sdk-core";
import {
  bumpSessionGeneration,
  canRestoreActiveTurnSnapshot,
  getSessionGeneration,
  observeMessageIdentity,
  sessionGenerationScopeKey,
} from "./hooks/rowIdentityLedger";

import { useAppStore } from "@/shared/store/app-store";
import { outputContentToText } from "@/shared/types/domain";
import type {
  ChatRenderBlock,
  ChatTimelineItem,
  ChatTimelinePhase,
  ChatTurnMetrics,
  ChatUserInput,
} from "@/shared/types/ui";

function chatState() { return chatBatchState() ?? useAppStore.getState(); }

export interface ApplyStreamEventOptions {
  scopeKey?: string;
  historyGeneration?: number;
}

/** Mutate the reducer in order and publish one visible state per batch. */
export function applyStreamEventBatch(
  sessionId: string,
  events: TimelineEvent[],
  budgetMs = Infinity,
  onCompletedTurn?: (turn: SessionHistoryTurn, eventId: string) => void,
  options?: ApplyStreamEventOptions,
) {
  let consumed = 0;
  const deadline = performance.now() + budgetMs;
  batchChatUpdates(chatState(), () => {
    for (const event of events) {
      const completed = applyStreamEvent(sessionId, event, options);
      if (completed) onCompletedTurn?.(completed, event.eventId);
      consumed += 1;
      if (performance.now() >= deadline) break;
    }
  });
  return consumed;
}

const eventAccumulators = new Map<string, LiveTurnProjection>();

function eventAccumulator(sessionId: string) {
  let accumulator = eventAccumulators.get(sessionId);
  if (!accumulator) {
    accumulator = new LiveTurnProjection();
    eventAccumulators.set(sessionId, accumulator);
  }
  return accumulator;
}

function withoutPendingAutomationInput(inputs: import("@/shared/types/ui").StreamSessionState["pendingAutomationInputs"], turnId: string) {
  if (!inputs?.[turnId]) return inputs;
  const remaining = { ...inputs };
  delete remaining[turnId];
  return remaining;
}

function isPrecedingNotice({ event }: TimelineEvent): boolean {
  return event.type === "systemNotice" && event.data.notice.content.type === "gitPlacement";
}

function clearEventAccumulator(sessionId: string) {
  eventAccumulators.delete(sessionId);
}

export interface ChatTimelineBuildResult {
  blocks: ChatRenderBlock[];
  inputItems: Array<{
    messageId: string;
    itemIndex: number;
    text: string;
    fileIds: string[];
  }>;
  messageIds: Set<string>;
}

export function buildBlocksFromHistorySnapshot(response: SessionHistoryResponse | undefined): ChatTimelineBuildResult {
  const result: ChatTimelineBuildResult = { blocks: [], inputItems: [], messageIds: new Set() };
  const { hidden } = primaryProgress(response);
  const contacts = new Map<string, Set<string>>();
  for (const turn of response?.data ?? []) {
    const primary = turn.notices.some(({ event }) =>
      event.type === "systemNotice" && event.data.notice.content.type === "primaryOutcome");
    const built = buildTurnBlocks({
      automationInput: turn.automationInput,
      identity: turn.identity, messages: turn.result.result.messages,
      notices: primary ? turn.notices.filter(({ eventId }) => !hidden.has(eventId)) : turn.notices,
      precedingNotices: turn.precedingNotices,
      metrics: toChatTurnMetrics(turn.result.result.metrics, turn.result.status === "completed" ? "completed" : "failed"),
      error: turn.result.status === "failed" ? turn.result.result.failure.error : undefined,
    });
    for (const block of built.blocks) {
      if (primary && block.kind === "timeline" && !block.items.length && !block.error) continue;
      if (block.kind === "notice" && block.notice.content.type === "primaryOutcome") {
        const { content } = block.notice;
        const { kind, requestId, agentIds } = content.data;
        if (requestId && (kind === "handoff" || kind === "activity")) {
          // Preserve each peer's first contact time across clarifications and later handoffs.
          const seen = contacts.get(requestId) ?? new Set<string>();
          const peers = agentIds.filter(id => !seen.has(id));
          if (!peers.length) continue;
          for (const id of peers) seen.add(id);
          contacts.set(requestId, seen);
          block.notice = { ...block.notice, content: { ...content, data: { ...content.data, agentIds: peers } } };
        }
      }
      result.blocks.push(block);
    }
    result.blocks.push(...steeringBlocks(turn.identity.sessionId, turn.pendingSteering, true));
    const inputOffset = result.inputItems.length;
    result.inputItems.push(...built.inputItems.map((item) => ({ ...item, itemIndex: item.itemIndex + inputOffset })));
    for (const id of built.messageIds) result.messageIds.add(id);
  }
  return result;
}

function historyNoticeBlock(envelope: TimelineEvent): Extract<ChatRenderBlock, { kind: "notice" }> {
  const { event } = parseTimelineEvent(envelope);
  if (event.type !== "systemNotice") throw new Error("Invalid history notice.");
  return { id: `notice-${envelope.eventId}`, kind: "notice", notice: event.data.notice, occurredAt: event.data.notice.content.type === "primaryOutcome" ? event.data.occurredAt : undefined, live: false };
}

function buildTurnBlocks({ identity, messages, metrics, notices, precedingNotices = [], error, automationInput, live = false }: {
  automationInput?: import("@talos/sdk-browser").AutomationInputOrigin | null;
  identity: ActiveTurnSnapshot["identity"]; messages: AgentMessage[];
  metrics: ChatTurnMetrics; notices: TimelineEvent[]; precedingNotices?: TimelineEvent[]; error?: AgentTurnFailed["error"]; live?: boolean;
}): ChatTimelineBuildResult {
  const blocks: ChatRenderBlock[] = precedingNotices.map(historyNoticeBlock);
  const inputItems: ChatTimelineBuildResult["inputItems"] = [];
  const messageIds = new Set<string>();
  let inputIndex = 0;
  const toolItems = new Map<string, Extract<ChatTimelineItem, { kind: "tool_call" }>>();
  let segmentMessageId: string | undefined;
  let timeline: Extract<ChatRenderBlock, { kind: "timeline" }> | undefined;

  const ensureTimeline = () => {
    timeline ??= {
      id: segmentMessageId
        ? `timeline-${identity.sessionId}-${identity.turnId}-${segmentMessageId}`
        : `timeline-${identity.sessionId}-${identity.turnId}`,
      kind: "timeline",
      items: [],
      live,
    };
    return timeline;
  };
  const flushTimeline = () => {
    if (timeline?.items.length) {
      blocks.push(timeline);
    }
    timeline = undefined;
  };

  for (const message of messages) {
    messageIds.add(message.messageId);
    const input = message.role === "user" ? messageUserInput(message) : undefined;
    if (input && hasUserInput(input)) {
      flushTimeline();
      blocks.push({
        id: `user-${identity.turnId}-${message.messageId}`,
        kind: "user",
        turnId: identity.turnId,
        messageId: message.messageId,
        createdAt: message.createdAt,
        ...(automationInput?.messageId === message.messageId ? { automationOrigin: automationInput.origin } : {}),
        ...input,
        live: false,
      });
      if (!isSubagentReport(message)) {
        inputItems.push({ messageId: message.messageId, itemIndex: inputIndex, ...input });
        inputIndex += 1;
      }
      segmentMessageId = message.messageId;
    }

    for (const block of message.blocks) {
      if (block.content.type === "userContent") {
        continue;
      }
      if (block.content.type === "toolCall") {
        const item = blockToChatItem(block);
        if (item?.kind === "tool_call") {
          toolItems.set(block.content.data.callId, item);
          ensureTimeline().items.push(item);
        }
        continue;
      }
      if (block.content.type === "toolResult") {
        const tool = toolItems.get(block.content.data.callId);
        if (tool) {
          Object.assign(tool, toolResultUpdate(block.content.data, block.completedAt, block.status));
        }
        continue;
      }
      const item = blockToChatItem(block);
      if (item) {
        ensureTimeline().items.push(item);
      }
    }
  }

  if (error) {
    ensureTimeline().error = decodeApiError(error);
  }
  if (timeline) {
    timeline.metrics = metrics;
    if (metrics.state === "completed") timeline.completedTurnId = identity.turnId;
    if (timeline.error || timeline.items.length > 0 || hasMetrics(metrics)) {
      blocks.push(timeline);
    }
  } else if (hasMetrics(metrics)) {
    blocks.push({
      id: segmentMessageId
        ? `timeline-${identity.sessionId}-${identity.turnId}-${segmentMessageId}`
        : `timeline-${identity.sessionId}-${identity.turnId}`,
      kind: "timeline",
      items: [],
      metrics,
      live,
    });
  }
  blocks.push(...notices.filter(visibleNotice).map(historyNoticeBlock));
  return { blocks, inputItems, messageIds };
}

export function applyStreamEvent(
  sessionId: string,
  envelope: TimelineEvent,
  options?: ApplyStreamEventOptions,
): SessionHistoryTurn | undefined {
  const { event: payload } = parseTimelineEvent(envelope);
  if (payload.data.identity.sessionId !== sessionId) {
    return;
  }

  const state = chatState();
  const scopeKey = options?.scopeKey ?? sessionGenerationScopeKey("", sessionId);
  const currentGeneration = getSessionGeneration(scopeKey);
  const incomingGeneration = options?.historyGeneration;
  if (incomingGeneration !== undefined) {
    if (incomingGeneration < currentGeneration) {
      return;
    }
    if (incomingGeneration > currentGeneration) {
      const nextGen = bumpSessionGeneration(scopeKey, incomingGeneration);
      clearEventAccumulator(sessionId);
      state.resetStream(sessionId, { clearIdentities: true, historyGeneration: nextGen });
    }
  }

  const stream = chatState().streams[sessionId];
  if (
    stream?.lastEventSeq !== undefined &&
    envelope.eventSeq <= stream.lastEventSeq
  ) {
    return;
  }
  if (payload.type === "systemNotice") {
    const notice = payload.data.notice.content;
    if (notice.type === "steeringWithdrawn") {
      const pendingSteering = stream?.pendingSteering?.filter(m => m.messageId !== notice.data || m.turnId !== payload.data.identity.turnId);
      state.setStreamMeta(sessionId, { pendingSteering, lastEventId: envelope.eventId, lastEventSeq: envelope.eventSeq });
      return;
    }
    if (payload.data.notice.content.type === "primaryOutcome") {
      const { identity, occurredAt } = payload.data;
      const { kind, text, fileIds, error } = payload.data.notice.content.data;
      const accumulator = eventAccumulator(sessionId);
      const messages = accumulator.messages().filter(message => message.turnId === identity.turnId && message.role === "user");
      // Cancellation can change a handoff in place without retracting its public text.
      if (kind !== "failed" && text) {
        const messageId = `primary-outcome:${identity.turnId}:${envelope.eventSeq}`;
        const reply: AgentMessage = {
          messageId, turnId: identity.turnId, role: "agent", status: "completed",
          createdAt: occurredAt, completedAt: occurredAt,
          blocks: [{
            blockId: `${messageId}:text`, status: "completed", startedAt: occurredAt, completedAt: occurredAt,
            content: { type: "assistantText", data: { phase: "finalAnswer", text } },
          }],
        };
        messages.push(reply);
      }
      const metrics = projectionMetrics(accumulator);
      const result: AgentRunResult = kind === "failed" && error
        ? { status: "failed", result: { messages, metrics, failure: { error, retryable: false } } }
        : { status: "completed", result: { messages, metrics, completion: { stopReason: "endTurn" } } };
      const completed = { identity, result, notices: [envelope], precedingNotices: [], completedEventSeq: envelope.eventSeq,
        completedAt: occurredAt, automationInput: null };
      // A return from older Work may arrive while another user send awaits admission.
      // Append its message without completing that send or dropping its live state.
      if (stream?.isStreaming && (stream.activeTurnId
        ? stream.activeTurnId !== identity.turnId
        : stream.pendingInput && stream.pendingInput.phase !== "completed" && !messages.some(message => message.role === "user"))) {
        state.setStreamMeta(sessionId, { lastEventId: envelope.eventId, lastEventSeq: envelope.eventSeq });
        return completed;
      }
      markPendingInputCompleted(sessionId);
      state.resetLiveResponse(sessionId);
      state.setSessionStatus(sessionId, error ? "error" : undefined);
      state.setStreamError(sessionId, error);
      state.setStreamMeta(sessionId, { isStreaming: false, connectionState: "idle", activeTurnId: undefined,
        lastOutcome: kind === "reply" && (text?.trim() || fileIds?.length) ? { status: "completed", occurredAt, turnId: identity.turnId, eventSeq: envelope.eventSeq }
          : kind === "failed" ? { status: error?.code === "cancelled" ? "stopped" : "failed", occurredAt, turnId: identity.turnId, eventSeq: envelope.eventSeq } : undefined,
        lastEventId: envelope.eventId, lastEventSeq: envelope.eventSeq });
      clearEventAccumulator(sessionId);
      return { ...completed, automationInput: stream?.automationInput ?? null };
    }
    if (isPrecedingNotice(envelope)) {
      state.setStreamMeta(sessionId, {
        pendingPlacementNotices: [...(stream?.pendingPlacementNotices ?? []), envelope],
      });
    } else {
      eventAccumulators.get(sessionId)?.recordNotice(envelope);
    }
    state.upsertNotice(sessionId, envelope.eventId, payload.data.notice);
    state.setStreamMeta(sessionId, { lastEventId: envelope.eventId, lastEventSeq: envelope.eventSeq });
    return;
  }
  const event = payload.data;
  const sameTurn = stream?.activeTurnId === event.identity.turnId;
  // A terminal event for older Work must not settle a newer live Turn.
  if (stream?.isStreaming && stream.activeTurnId && !sameTurn &&
    (event.payload.type === "turnCompleted" || event.payload.type === "turnFailed")) {
    state.setStreamMeta(sessionId, { lastEventId: envelope.eventId, lastEventSeq: envelope.eventSeq });
    return;
  }
  if (!sameTurn) {
    if (stream?.activeTurnId) {
      state.resetLiveResponse(sessionId);
    }
    clearEventAccumulator(sessionId);
  }

  const accumulator = eventAccumulator(sessionId);
  if (!accumulator.apply(event)) {
    return;
  }

  state.setStreamMeta(sessionId, {
    activeTurnId: event.identity.turnId,
    automationInput: sameTurn ? stream?.automationInput : stream?.pendingAutomationInputs?.[event.identity.turnId],
    pendingAutomationInputs: withoutPendingAutomationInput(stream?.pendingAutomationInputs, event.identity.turnId),
    lastEventId: envelope.eventId,
    lastEventSeq: envelope.eventSeq,
    lastSequence: event.sequence,
    pendingSteering: sameTurn ? stream?.pendingSteering : undefined, steeringEnded: false,
    isStreaming: true,
    connectionState: sameTurn && stream?.connectionState === "cancelling" ? "cancelling" : "streaming",
    ...(stream?.reconnectAttempt ? { error: undefined } : {}),
    reconnectAttempt: undefined, showReconnectControls: false,
  });

  let completed: SessionHistoryTurn | undefined;
  if (event.payload.type === "turnCompleted" || event.payload.type === "turnFailed") {
    const messages = accumulator.messages();
    const metrics = projectionMetrics(accumulator);
    const result: AgentRunResult = event.payload.type === "turnCompleted"
      ? { status: "completed", result: { messages, metrics, completion: event.payload.data } }
      : { status: "failed", result: { messages, metrics, failure: event.payload.data } };
    const notices = accumulator.notices();
    completed = {
      identity: event.identity, result, pendingSteering: sameTurn ? stream?.pendingSteering : undefined,
      notices: notices.filter(notice => !isPrecedingNotice(notice)),
      precedingNotices: [...new Map([
        ...notices.filter(isPrecedingNotice),
        ...(stream?.pendingPlacementNotices ?? []),
      ].map(notice => [notice.eventId, notice])).values()],
      automationInput: chatState().streams[sessionId]?.automationInput ?? null,
      completedEventSeq: envelope.eventSeq, completedAt: event.occurredAt,
    };
    state.setStreamMeta(sessionId, { pendingPlacementNotices: undefined, steeringEnded: true });
  }

  switch (event.payload.type) {
    case "steeringSubmitted": {
      const message = event.payload.data;
      const previous = sameTurn ? stream?.pendingSteering ?? [] : [];
      if (!previous.some(m => m.messageId === message.messageId)) {
        state.setStreamMeta(sessionId, { pendingSteering: [...previous, message] });
      }
      return;
    }
    case "turnStarted":
      state.setStreamError(sessionId, undefined);
      state.setSessionStatus(sessionId, "running");
      return;
    case "messageStarted":
      applyMessageStarted(
        sessionId,
        event.identity.turnId,
        accumulator.message(event.payload.data.message.messageId) ?? event.payload.data.message,
      );
      return;
    case "messageBlockStarted":
      applyBlockStarted(
        sessionId,
        event.identity.turnId,
        accumulator.block(event.payload.data.messageId, event.payload.data.block.blockId) ??
          event.payload.data.block,
      );
      return;
    case "messageBlockDelta":
      applyBlockDelta(
        sessionId,
        accumulator,
        event.identity.turnId,
        event.payload.data.messageId,
        event.payload.data.blockId,
        event.payload.data.delta,
        event.sequence,
      );
      return;
    case "messageBlockCompleted":
      applyBlockCompleted(
        sessionId,
        accumulator,
        event.identity.turnId,
        event.payload.data.block,
      );
      return;
    case "messageSnapshot": {
      const metrics = toChatTurnMetrics(projectionMetrics(accumulator), "running");
      const notices = accumulator.notices();
      const content = buildTurnBlocks({
        identity: event.identity, messages: accumulator.messages(), metrics, live: true,
        automationInput: chatState().streams[sessionId]?.automationInput,
        precedingNotices: notices.filter(isPrecedingNotice),
        notices: notices.filter(notice => !isPrecedingNotice(notice)),
      });
      state.restoreTurnContent(sessionId, preserveInputActivationModes(content.blocks, state.streams[sessionId]?.blocks), metrics);
      if (sameTurn && stream?.pendingUserAction) {
        applyWaitingForUserAction(sessionId, event.identity.turnId, stream.pendingUserAction, accumulator);
      }
      return;
    }
    case "messageCompleted":
      if (sameTurn && event.payload.data.role === "user" && stream?.pendingSteering?.length) {
        const { messageId } = event.payload.data;
        state.setStreamMeta(sessionId, { pendingSteering: stream.pendingSteering.filter(m => m.messageId !== messageId) });
      }
      applyMessageCompleted(
        sessionId,
        event.identity.turnId,
        accumulator.message(event.payload.data.messageId) ?? event.payload.data,
        accumulator,
      );
      return;
    case "userActionRequested":
    case "waitingForInput":
      if (event.payload.data.type === "userAction") {
        applyWaitingForUserAction(sessionId, event.identity.turnId, structuredClone(event.payload.data.action), accumulator);
      }
      return;
    case "metricsUpdated":
      state.setTurnMetrics(
        sessionId,
        event.identity.turnId,
        toChatTurnMetrics(accumulator.metrics() ?? event.payload.data, "running"),
      );
      return;
    case "turnCompleted":
      markPendingInputCompleted(sessionId);
      completeTurnMetrics(sessionId, event.identity.turnId, "completed");
      state.setPendingUserAction(sessionId, undefined);
      state.setTimelineLive(sessionId, false, event.identity.turnId);
      state.setSessionStatus(sessionId, undefined);
      state.setStreamMeta(sessionId, { isStreaming: false, connectionState: "idle",
        lastOutcome: event.payload.data.stopReason === "endTurn" ? { status: "completed", occurredAt: event.occurredAt, turnId: event.identity.turnId, eventSeq: envelope.eventSeq } : undefined,
      });
      clearEventAccumulator(sessionId);
      return completed;
    case "turnFailed":
      completeTurnMetrics(sessionId, event.identity.turnId, "failed");
      state.setTimelineLive(sessionId, false);
      state.setPendingUserAction(sessionId, undefined);
      state.setSessionStatus(sessionId, "error");
      state.setStreamError(sessionId, event.payload.data.error);
      state.setStreamMeta(sessionId, {
        isStreaming: false, connectionState: "idle",
        lastOutcome: { status: event.payload.data.error.code === "cancelled" ? "stopped" : "failed", occurredAt: event.occurredAt, turnId: event.identity.turnId, eventSeq: envelope.eventSeq },
      });
      clearEventAccumulator(sessionId);
      return completed;
  }
}

function preserveInputActivationModes(blocks: ChatRenderBlock[], previousBlocks: ChatRenderBlock[] | undefined) {
  const previous = new Map(previousBlocks?.map((block) => [block.id, block]));
  return blocks.map((block) => {
    const known = previous.get(block.id);
    return block.kind === "user" && !block.activationMode && known?.kind === "user" && known.activationMode
      ? { ...block, activationMode: known.activationMode } : block;
  });
}

/** Restore the running Turn and its matching offset before receiving later events. */
export function restoreActiveTurn(
  sessionId: string,
  snapshot: ActiveTurnSnapshot,
) {
  if (snapshot.identity.sessionId !== sessionId) return;
  const current = chatState().streams[sessionId];
  const decision = canRestoreActiveTurnSnapshot(current, snapshot);
  if (decision === "ignore") return;
  if (current?.activeTurnId === snapshot.identity.turnId && snapshot.automationInput) {
    chatState().setStreamMeta(sessionId, { automationInput: snapshot.automationInput });
  }
  if (decision === "metadata_only") {
    batchChatUpdates(chatState(), () => applyActiveTurnSnapshot(sessionId, snapshot));
    return;
  }
  batchChatUpdates(chatState(), () => {
    const state = chatState();
    state.resetLiveResponse(sessionId);
    applyActiveTurnSnapshot(sessionId, snapshot);
    const accumulator = eventAccumulator(sessionId);
    accumulator.restore(snapshot);
    let rowIdentities = chatState().streams[sessionId]?.rowIdentities;
    for (const message of [...snapshot.messages, ...snapshot.pendingSteering ?? []]) {
      if (message.role === "user") {
        rowIdentities = observeMessageIdentity(rowIdentities, {
          messageId: message.messageId,
          turnId: snapshot.identity.turnId,
          visible: true,
        }).ledger;
      }
    }
    const metrics = toChatTurnMetrics(snapshot.metrics, "running");
    const content = buildTurnBlocks({
      ...snapshot, metrics, live: true,
      precedingNotices: snapshot.notices.filter(isPrecedingNotice),
      notices: snapshot.notices.filter(notice => !isPrecedingNotice(notice)),
    });
    const restored = preserveInputActivationModes(content.blocks, current?.blocks);
    chatState().restoreTurnContent(sessionId, restored, metrics);
    if (snapshot.pendingInput?.type === "userAction") {
      applyWaitingForUserAction(sessionId, snapshot.identity.turnId, snapshot.pendingInput.action, accumulator);
    }
    chatState().setStreamMeta(sessionId, {
      lastEventId: snapshot.lastEventId, lastEventSeq: snapshot.lastEventSeq,
      lastSequence: snapshot.lastSequence, pendingSteering: snapshot.pendingSteering, steeringEnded: false,
      rowIdentities,
      connectionState: snapshot.cancellationRequested || snapshot.state === "cancelling" ? "cancelling" : "detached",
    });
  });
}

export function applyActiveTurnSnapshot(sessionId: string, activeTurn: TimelineActiveTurn) {
  const state = chatState();
  const stream = state.streams[sessionId];
  const turnChanged = stream?.activeTurnId !== activeTurn.identity.turnId;
  if (turnChanged) {
    if (stream?.activeTurnId) {
      state.resetLiveResponse(sessionId);
    }
    clearEventAccumulator(sessionId);
  }

  state.setSessionStatus(sessionId, "running");
  state.setTimelineLive(sessionId, true);
  state.setStreamMeta(sessionId, {
    automationInput: activeTurn.automationInput ?? (stream?.pendingAutomationInputs?.[activeTurn.identity.turnId] ?? (turnChanged ? undefined : stream?.automationInput)),
    pendingAutomationInputs: withoutPendingAutomationInput(stream?.pendingAutomationInputs, activeTurn.identity.turnId),
    activeTurnId: activeTurn.identity.turnId,
    activeMessageId: activeTurn.initialMessageId ?? undefined,
    lastEventSeq: stream?.lastEventSeq,
    lastSequence: turnChanged ? undefined : stream?.lastSequence,
    isStreaming: true,
    connectionState: activeTurn.cancellationRequested || activeTurn.state === "cancelling" ? "cancelling" : "detached",
    reconnectAttempt: turnChanged ? 0 : stream?.reconnectAttempt ?? 0,
    showReconnectControls: !turnChanged && Boolean(stream?.showReconnectControls),
  });
}

export type InactiveTurnClearReason =
  | "idle_snapshot"
  | "resource_not_found"
  | "settled_by_history"
  | "generation_reset";

export function clearInactiveTurnSnapshot(
  sessionId: string,
  reason: InactiveTurnClearReason = "idle_snapshot",
) {
  const state = chatState();
  if (reason === "idle_snapshot" && state.streams[sessionId]?.isStreaming) {
    return;
  }
  state.setPendingUserAction(sessionId, undefined);
  state.setSessionStatus(sessionId, undefined);
  state.setTimelineLive(sessionId, false);
  state.setStreamMeta(sessionId, {
    automationInput: undefined, pendingSteering: undefined, steeringEnded: undefined,
    activeTurnId: undefined,
    activeMessageId: undefined,
    isStreaming: false,
    connectionState: "idle",
    reconnectAttempt: undefined,
    showReconnectControls: undefined,
  });
  clearEventAccumulator(sessionId);
}

function applyMessageStarted(
  sessionId: string,
  turnId: string,
  message: AgentMessage,
) {
  const state = chatState();
  if (message.role !== "user") {
    return;
  }
  const observed = observeMessageIdentity(state.streams[sessionId]?.rowIdentities, {
    messageId: message.messageId,
    turnId,
    visible: true,
  });
  const input = messageUserInput(message);
  if (hasUserInput(input)) {
    state.upsertUserInputBlock(sessionId, turnId, message.messageId, { ...input, createdAt: message.createdAt });
  }
  const pending = state.streams[sessionId]?.pendingInput;
  if (hasUserInput(input) && pending?.serverMessageId === message.messageId) {
    state.setPendingInput(sessionId, {
      ...pending,
      serverMessageId: message.messageId,
      rowKey: observed.entry.rowKey,
      phase: "completed",
    });
  }
  const action = state.streams[sessionId]?.pendingUserAction;
  if (action && message.blocks.some(({ content }) =>
    content.type === "userContent" && content.data.type === "userActionResponse" && content.data.actionId === action.actionId
  )) {
    state.setPendingUserAction(sessionId, undefined);
    if (action.itemId) {
      state.updateTimelineTool(sessionId, turnId, action.itemId, { status: "running", prompt: undefined });
    }
  }
  state.setStreamMeta(sessionId, {
    activeTurnId: turnId,
    activeMessageId: state.streams[sessionId]?.activeMessageId ?? message.messageId,
    rowIdentities: observed.ledger,
  });
}

function applyBlockStarted(
  sessionId: string,
  turnId: string,
  block: AgentMessageBlock,
) {
  const item = blockToChatItem(block);
  if (item) {
    chatState().upsertTimelineItem(sessionId, turnId, item);
  }
}

function applyBlockDelta(
  sessionId: string,
  accumulator: LiveTurnProjection,
  turnId: string,
  messageId: string,
  blockId: string,
  delta: AgentMessageBlockDeltaContent,
  sequence: number,
) {
  const block = accumulator.block(messageId, blockId);
  if (!block) {
    return;
  }
  const state = chatState();
  switch (delta.type) {
    case "text": {
      const item = blockToChatItem(block);
      if (item) {
        state.appendTimelineItemText(sessionId, turnId, item, delta.data, sequence);
      }
      return;
    }
    case "assistantTextPhase":
      if (block.content.type === "assistantText") {
        state.commitTimelineAssistantText(
          sessionId,
          turnId,
          blockId,
          assistantPhase(delta.data),
        );
      }
      return;
    case "toolCallArguments":
      if (block.content.type === "toolCall") {
        const args = block.content.data.arguments;
        if (args.state === "streaming") {
          state.updateTimelineTool(sessionId, turnId, blockId, {
            arguments: args.jsonFragment,
          });
        }
      }
      return;
    case "toolProgress":
      if (block.content.type === "toolCall") {
        state.updateTimelineTool(sessionId, turnId, blockId, {
          progress: toolProgressMessages(block.content.data),
        });
      }
      return;
    case "contextCompaction":
      if (block.content.type === "contextCompaction") {
        const item = blockToChatItem(block);
        if (item) {
          state.upsertTimelineItem(sessionId, turnId, item);
        }
      }
      return;
  }
}

function toolResultUpdate(
  result: Extract<AgentMessageBlockContent, { type: "toolResult" }>["data"],
  completedAt: AgentMessageBlock["completedAt"],
  status: AgentMessageBlock["status"],
) {
  return {
    output: outputContentToText(result.content),
    contentItems: result.content,
    executionMetrics: result.metrics,
    isError: result.isError,
    status: status === "completed" && result.isError ? "failed" : status,
    completedAtMs: completedAt === null ? null : completedAt * 1000,
  } as const;
}

function applyBlockCompleted(
  sessionId: string,
  accumulator: LiveTurnProjection,
  turnId: string,
  block: AgentMessageBlock,
) {
  if (block.content.type === "toolResult") {
    const toolRef = accumulator.toolCall(block.content.data.callId);
    if (!toolRef) {
      return;
    }
    chatState().updateTimelineTool(
      sessionId, turnId, toolRef.block.blockId, toolResultUpdate(block.content.data, block.completedAt, block.status),
    );
    return;
  }
  const item = blockToChatItem(block);
  if (item) {
    chatState().upsertTimelineItem(sessionId, turnId, item);
  }
}

function applyMessageCompleted(
  sessionId: string,
  turnId: string,
  message: AgentMessage,
  accumulator: LiveTurnProjection,
) {
  if (message.role === "user") {
    applyMessageStarted(sessionId, turnId, message);
    return;
  }
  const state = chatState();
  for (const block of message.blocks) {
    if (block.content.type === "toolResult") {
      applyBlockCompleted(sessionId, accumulator, turnId, block);
      continue;
    }
    const item = blockToChatItem(block);
    if (item) {
      // Results arrive in a separate message and must survive the call snapshot.
      if (item.kind === "tool_call") state.upsertTimelineItem(sessionId, turnId, item);
      else state.replaceTimelineItem(sessionId, turnId, item);
    }
  }
}

function applyWaitingForUserAction(
  sessionId: string,
  turnId: string,
  action: PendingUserAction,
  accumulator: LiveTurnProjection,
) {
  const state = chatState();
  state.setPendingUserAction(sessionId, action);
  state.setSessionStatus(sessionId, "running");
  state.setTimelineLive(sessionId, true);
  state.setStreamMeta(sessionId, { isStreaming: true, connectionState: "detached" });
  const itemId = action.itemId;
  if (!itemId) {
    return;
  }
  const toolRef = accumulator.toolCall(action.callId);
  if (toolRef) {
    state.updateTimelineTool(sessionId, turnId, toolRef.block.blockId, {
      status: "waitingForInput",
      prompt: userActionPrompt(action),
    });
    return;
  }
  state.upsertTimelineItem(sessionId, turnId, {
    itemId,
    sourceItemId: itemId,
    kind: "tool_call",
    phase: "acting",
    status: "waitingForInput",
    title: userActionToolName(action),
    callId: action.callId,
    toolName: userActionToolName(action),
    arguments: null,
    progress: [{ kind: "status", message: "Waiting for user input." }],
    prompt: userActionPrompt(action),
    startedAtMs: Date.now(),
    completedAtMs: null,
  });
}

function blockToChatItem(block: AgentMessageBlock): ChatTimelineItem | undefined {
  const base = {
    itemId: block.blockId,
    sourceItemId: block.blockId,
    status: block.status,
    startedAtMs: block.startedAt * 1000,
    completedAtMs: block.completedAt === null ? null : block.completedAt * 1000,
  };
  switch (block.content.type) {
    case "userContent":
      return undefined;
    case "reasoning":
      return {
        ...base,
        kind: "reasoning",
        phase: "thinking",
        text: block.content.data.text,
      };
    case "assistantText":
      return {
        ...base,
        kind: "assistant_text",
        phase: assistantPhase(block.content.data.phase),
        text: block.content.data.text,
      };
    case "toolCall":
      return {
        ...base,
        kind: "tool_call",
        phase: "acting",
        title: block.content.data.name,
        callId: block.content.data.callId,
        toolName: block.content.data.name,
        arguments: toolArguments(block.content.data.arguments),
        progress: toolProgressMessages(block.content.data),
      };
    case "toolResult":
      return undefined;
    case "executionSummary":
      return {
        ...base,
        kind: "execution_summary",
        phase: "system",
        text: block.content.data.text,
      };
    case "contextCompaction":
      return {
        ...base,
        kind: "context_compaction",
        phase: "system",
        text: contextCompactionText(block.content.data),
        trigger: block.content.data.trigger,
        stage: block.content.data.stage,
        outcome: block.content.data.outcome,
        metrics: block.content.data.metrics,
      };
    case "systemNotice":
      return {
        ...base,
        kind: "system_notice",
        phase: "system",
        text: block.content.data.content.type === "text" ? block.content.data.content.data : "",
        notice: block.content.data,
      };
  }
}

function assistantPhase(phase: AgentAssistantTextPhase): ChatTimelinePhase {
  switch (phase) {
    case "pending":
      return "pending";
    case "commentary":
      return "commentary";
    case "finalAnswer":
      return "final_answer";
  }
}

function toolProgressMessages({ name, progress }: Extract<AgentMessageBlockContent, { type: "toolCall" }>["data"]) {
  // Older servers persisted these two start notices alongside the tool state.
  const executing = `Executing ${name}`;
  return progress.flatMap(({ kind, text }) =>
    kind === "status" && (text === executing || text === "execution started")
      ? [] : [{ kind, message: text }],
  );
}

function toolArguments(
  args: Extract<AgentMessageBlockContent, { type: "toolCall" }>["data"]["arguments"],
) {
  return args.state === "streaming" ? args.jsonFragment : args.value;
}

function hasUserInput(input: ChatUserInput) {
  return Boolean(input.text.trim() || input.fileIds.length > 0);
}

function projectionMetrics(accumulator: LiveTurnProjection): AgentRunMetrics {
  return accumulator.metrics() ?? {
    modelRounds: 0, toolCalls: 0, toolSuccesses: 0, toolErrors: 0, context: null, durationMs: null,
    usage: { input_tokens: 0, output_tokens: 0, total_tokens: 0, cache_creation_input_tokens: null, cache_read_input_tokens: null },
  };
}

function toChatTurnMetrics(
  metrics: AgentRunMetrics,
  state: ChatTurnMetrics["state"],
): ChatTurnMetrics {
  return { ...metrics, state };
}

function hasMetrics(metrics: ChatTurnMetrics) {
  return (
    metrics.state !== "running" ||
    metrics.modelRounds > 0 ||
    metrics.toolCalls > 0 ||
    metrics.toolSuccesses > 0 ||
    metrics.toolErrors > 0 ||
    metrics.usage.total_tokens > 0 ||
    metrics.durationMs != null
  );
}

function contextCompactionText(
  content: Extract<AgentMessageBlockContent, { type: "contextCompaction" }>["data"],
) {
  const message = content.message?.trim();
  if (message) {
    return message;
  }
  const stage = formatProtocolLabel(content.stage);
  const outcome = content.outcome ? ` (${formatProtocolLabel(content.outcome)})` : "";
  return `Context compaction: ${stage}${outcome}`;
}

function formatProtocolLabel(value: string) {
  return value
    .split("_")
    .filter(Boolean)
    .map((part) => `${part.charAt(0).toUpperCase()}${part.slice(1)}`)
    .join(" ");
}

function userActionToolName(action: PendingUserAction) {
  switch (action.params.type) {
    case "dynamicToolResult":
      return action.params.params.toolName;
    case "question":
      return "AskUserQuestion";
    case "form":
      return action.params.params.title;
    case "externalPermission":
      return action.params.params.title;
    case "sandboxApproval":
      return action.params.params.toolName;
  }
}

function userActionPrompt(action: PendingUserAction) {
  switch (action.params.type) {
    case "dynamicToolResult":
      return undefined;
    case "question":
      return action.params.params.question;
    case "form":
      return action.params.params.description ?? action.params.params.title;
    case "externalPermission":
      return action.params.params.description ?? action.params.params.title;
    case "sandboxApproval":
      return action.params.params.reason;
  }
}

function markPendingInputCompleted(sessionId: string) {
  const state = chatState();
  const pending = state.streams[sessionId]?.pendingInput;
  if (!pending) {
    return;
  }
  state.setPendingInput(sessionId, { ...pending, phase: "completed" });
}

function completeTurnMetrics(
  sessionId: string,
  turnId: string,
  status: ChatTurnMetrics["state"],
) {
  const state = chatState();
  const metrics = state.streams[sessionId]?.turnMetrics;
  if (metrics) {
    state.setTurnMetrics(sessionId, turnId, { ...metrics, state: status });
  }
}
