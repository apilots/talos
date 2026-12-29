import { useEffect, useRef, useState } from "react";
import { AppProtocol, TalosApiError, TalosStreamTerminatedError, type SessionActiveTurnResponse, type SessionHistoryResponse, type TimelineActiveTurn } from "@talos/sdk-browser";

import { getActiveTurn, subscribeTimelineEvents } from "../api";
import { applyStreamEventBatch, restoreActiveTurn } from "../stream-events";
import { applyTimelineRecoverySnapshot, observeHistoryGeneration, timelineDisconnected, timelineRecovered } from "../timeline-recovery";
import type { useSessionMessageQueue } from "./useSessionMessageQueue";
import { useConnectionKey } from "./useChatQueries";
import { sessionRouteComputer } from "@/shared/api/session-route";
import { connectionScope } from "@/shared/store/connection-scope";
import { useAppStore } from "@/shared/store/app-store";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";
import { createTimelineEventBatcher } from "../timeline-event-batcher";
import { getSessionGeneration, sessionGenerationScopeKey, useSessionGeneration } from "./rowIdentityLedger";

const RECONNECT_DELAY_MS = 2_000;

export function useSessionTimelineEvents(
  sessionId: string,
  afterEventId: string | undefined,
  enabled: boolean,
  onTerminalTurn: (() => void | Promise<void>) | undefined,
  queue: Pick<ReturnType<typeof useSessionMessageQueue>, "onOpen" | "onDisconnect" | "onMessageQueueChanged"> | undefined,
  historyOptions: {
    onHistoryReset?: (nodeId?: string) => void;
    onCompletedTurn?: (turn: SessionHistoryResponse["data"][number], eventId: string) => void;
    onNotice?: (event: import("@talos/sdk-browser").TimelineEvent) => void;
    onActiveTurnMetadata?: (snapshot: Pick<NonNullable<SessionActiveTurnResponse["activeTurn"]>, "identity" | "automationInput">) => boolean;
    observerComputerId?: string;
    activeTurnState?: SessionActiveTurnResponse;
    history: SessionHistoryResponse | undefined;
    stableEventSeq: number;
    reloadHistory: () => Promise<SessionHistoryResponse>;
  },
) {
  const scope = useConnectionKey();
  const computerId = historyOptions.observerComputerId;
  const routeComputerId = computerId ?? sessionRouteComputer(sessionId);
  const generationScopeKey = sessionGenerationScopeKey(scope, sessionId, routeComputerId);
  const sessionGeneration = useSessionGeneration(generationScopeKey);
  const historyGeneration = historyOptions.history?.historyGeneration;
  const stopSubscriptionRef = useRef<(() => void) | undefined>(undefined);
  const prevGenerationRef = useRef({ generationScopeKey, sessionGeneration });
  const [retryGeneration, setRetryGeneration] = useState(0);
  const onTerminalTurnRef = useRef(onTerminalTurn);
  onTerminalTurnRef.current = onTerminalTurn;
  const queueRef = useRef(queue);
  queueRef.current = queue;
  const historyOptionsRef = useRef(historyOptions);
  historyOptionsRef.current = historyOptions;
  const afterEventIdRef = useRef(afterEventId);
  afterEventIdRef.current = afterEventId;

  useEffect(() => {
    if (!enabled) return;
    // A regular History refresh can also discover a remote clear. Fence old
    // callbacks before opening a subscription against the new History.
    if (observeHistoryGeneration(sessionId, generationScopeKey, historyGeneration)) return;
    const readCurrentTurn = () => computerId ? getActiveTurn(sessionId, computerId) : getActiveTurn(sessionId);
    const activeGeneration = sessionGeneration;
    let disposed = false;
    let controller = new AbortController();
    let reconnectTimer: number | undefined;
    let stabilityTimer: number | undefined;
    let finishReconnectDelay: (() => void) | undefined;
    const delayReconnect = () => new Promise<void>((resolve) => {
      finishReconnectDelay = resolve;
      reconnectTimer = window.setTimeout(() => { finishReconnectDelay = undefined; resolve(); }, RECONNECT_DELAY_MS);
    });
    let batcher: ReturnType<typeof createTimelineEventBatcher> | undefined;
    const isCurrentSubscription = (signal?: AbortSignal) =>
      !disposed && !signal?.aborted && connectionScope(useAppStore.getState().connection) === scope && getSessionGeneration(generationScopeKey) === activeGeneration;
    const stream = useAppStore.getState().streams[sessionId];
    const generationChanged = prevGenerationRef.current.generationScopeKey === generationScopeKey
      && prevGenerationRef.current.sessionGeneration !== sessionGeneration;
    prevGenerationRef.current = { generationScopeKey, sessionGeneration };
    if (generationChanged) historyOptionsRef.current.onHistoryReset?.(routeComputerId);
    const stableEventSeq = historyOptionsRef.current.stableEventSeq;
    let subscriptionCursor = generationChanged
      ? stream?.lastEventId
      : (stream?.lastEventSeq ?? 0) >= stableEventSeq
        ? stream?.lastEventId ?? afterEventIdRef.current
        : afterEventIdRef.current;

    const candidateState = historyOptionsRef.current.activeTurnState;
    const initialState = candidateState?.historyGeneration !== undefined && historyGeneration !== undefined &&
      candidateState.historyGeneration !== historyGeneration ? undefined : candidateState;
    const initialSnapshot = initialState?.activeTurn;
    if (initialSnapshot && stream?.activeTurnId === initialSnapshot.identity.turnId) {
      restoreActiveTurn(sessionId, initialSnapshot);
    }
    const expiredCursors = new Set<string>();
    let needsBootstrap = initialSnapshot !== undefined &&
      (initialSnapshot === null ? !stream?.isStreaming :
        !stream?.lastEventId || stream.activeTurnId !== initialSnapshot.identity.turnId ||
        (stream.lastEventSeq ?? 0) < initialSnapshot.lastEventSeq);
    const bindActiveMetadata = (snapshot: TimelineActiveTurn) => {
      const completed = historyOptionsRef.current.onActiveTurnMetadata?.(snapshot);
      const current = useAppStore.getState().streams[sessionId];
      if (!snapshot.automationInput) return;
      if (current?.activeTurnId === snapshot.identity.turnId) {
        useAppStore.getState().setStreamMeta(sessionId, { automationInput: snapshot.automationInput });
      } else if (!completed) {
        useAppStore.getState().setStreamMeta(sessionId, { pendingAutomationInputs: {
          ...current?.pendingAutomationInputs, [snapshot.identity.turnId]: snapshot.automationInput,
        } });
      }
    };
    const reconcileHistory = async (current: SessionActiveTurnResponse, history: SessionHistoryResponse) => {
      const coversCompleted = (value: SessionHistoryResponse) =>
        (current.historyGeneration === undefined || value.historyGeneration === undefined || current.historyGeneration === value.historyGeneration) &&
        (value.data.at(-1)?.completedEventSeq ?? 0) >= current.lastCompletedEventSeq;
      if (!coversCompleted(history)) {
        history = await historyOptionsRef.current.reloadHistory();
        if (!coversCompleted(history)) throw new Error("Session history does not cover the running Turn read.");
      }
      return history;
    };
    const subscribe = async () => {
      while (!disposed) {
        const subscriptionController = new AbortController();
        controller = subscriptionController;
        const previous = useAppStore.getState().streams[sessionId];
        let closed = false;
        const markHealthy = () => {
          if (closed || !isCurrentSubscription(subscriptionController.signal)) return;
          window.clearTimeout(stabilityTimer);
          timelineRecovered(sessionId);
        };
        if (previous?.reconnectAttempt && previous.connectionState !== "cancelling") {
          useAppStore.getState().setStreamMeta(sessionId, { connectionState: "reconnecting" });
        }
        let reconciliationError: unknown;
        try {
          if (needsBootstrap) {
            const loadedHistory = historyOptionsRef.current.history;
            if (!loadedHistory) throw new Error("Session history must load before restoring the running Turn.");
            const history = await reconcileHistory(initialState!, loadedHistory);
            if (!isCurrentSubscription(subscriptionController.signal)) return;
            const completed = !initialSnapshot || history.data.some((turn) => turn.identity.turnId === initialSnapshot.identity.turnId);
            if (completed) subscriptionCursor = history.lastStableEventId ?? undefined;
            else if (initialSnapshot) {
              restoreActiveTurn(sessionId, initialSnapshot);
              subscriptionCursor = initialSnapshot.lastEventId;
            }
            needsBootstrap = false;
          }
          const completedBeforeSubscription = historyOptionsRef.current.history?.data.at(-1)?.completedEventSeq ?? 0;
          const attemptBatcher = createTimelineEventBatcher((events) => {
            if (!isCurrentSubscription(subscriptionController.signal)) return events.length;
            const before = useAppStore.getState().streams[sessionId];
            const knownGeneration = before?.serverHistoryGeneration;
            const loadedGeneration = historyOptionsRef.current.history?.historyGeneration;
            const floor = knownGeneration !== undefined && loadedGeneration !== knownGeneration
              ? 0 : historyOptionsRef.current.stableEventSeq;
            const accepted = events.filter((event) => event.eventSeq > floor);
            const consumed = applyStreamEventBatch(
              sessionId, accepted, 8,
              (turn, eventId) => historyOptionsRef.current.onCompletedTurn?.(turn, eventId),
              { scopeKey: generationScopeKey, historyGeneration: activeGeneration },
            );
            const applied = accepted.slice(0, consumed);
            const last = applied.at(-1);
            if (last) {
              const current = useAppStore.getState().streams[sessionId];
              if (before?.reconnectAttempt && (current?.lastEventSeq ?? 0) > (before?.lastEventSeq ?? 0)) markHealthy();
              subscriptionCursor = (current?.lastEventSeq ?? 0) >= last.eventSeq
                ? current?.lastEventId ?? last.eventId : last.eventId;
            }
            for (const event of applied) {
              if (event.event.type === "systemNotice") historyOptionsRef.current.onNotice?.(event);
              if (event.event.type === "systemNotice" || (event.event.type === "agent" &&
                  (event.event.data.payload.type === "turnCompleted" || event.event.data.payload.type === "turnFailed"))) {
                void onTerminalTurnRef.current?.();
              }
            }
            return consumed === accepted.length ? events.length : events.indexOf(applied.at(-1)!) + 1;
          }, (error) => { reconciliationError = error; subscriptionController.abort(); });
          batcher = attemptBatcher;
          await subscribeTimelineEvents(
            sessionId,
            (event) => attemptBatcher.push(event),
            subscriptionController.signal,
            subscriptionCursor,
            {
              onOpen: () => {
                if (closed || !isCurrentSubscription(subscriptionController.signal)) return;
                useAppStore.getState().setStreamMeta(sessionId, { observationConnected: true });
                // An open acknowledgement alone can precede an immediate disconnect.
                window.clearTimeout(stabilityTimer);
                if (previous?.reconnectAttempt) stabilityTimer = window.setTimeout(markHealthy, RECONNECT_DELAY_MS);
                queueRef.current?.onOpen((error) => {
                  if (!isCurrentSubscription(subscriptionController.signal)) return;
                  reconciliationError = error;
                  subscriptionController.abort();
                });
                void (async () => {
                  await Promise.all([
                    onTerminalTurnRef.current?.(),
                    readCurrentTurn().then(async (current) => {
                      if (!isCurrentSubscription(subscriptionController.signal)) return;
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                      if (current.historyGeneration !== undefined &&
                        current.historyGeneration !== useAppStore.getState().streams[sessionId]?.serverHistoryGeneration ||
                        current.lastCompletedEventSeq > completedBeforeSubscription) await historyOptionsRef.current.reloadHistory();
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onActiveTurnChanged: (notice) => {
                if (!isCurrentSubscription(subscriptionController.signal)) return;
                const active = notice.state.activeTurn;
                if (active?.identity.sessionId === sessionId) {
                  const store = useAppStore.getState();
                  const cur = store.streams[sessionId];
                  if (cur?.activeTurnId === active.identity.turnId) {
                    if (active.cancellationRequested || active.state === "cancelling") store.setStreamMeta(sessionId, { connectionState: "cancelling" });
                    else if (cur.connectionState === "cancelling") store.setStreamMeta(sessionId, { connectionState: "detached" });
                  }
                  bindActiveMetadata(active);
                }
                void onTerminalTurnRef.current?.();
              },
              onAutomationChanged: (change) => {
                if (change.sessionId !== sessionId || !isCurrentSubscription(subscriptionController.signal)) return;
                void (async () => {
                  await Promise.all([
                    onTerminalTurnRef.current?.(),
                    readCurrentTurn().then((current) => {
                      if (!isCurrentSubscription(subscriptionController.signal)) return;
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onMessageQueueChanged: (change) => {
                if (isCurrentSubscription(subscriptionController.signal)) queueRef.current?.onMessageQueueChanged(change);
              },
            },
            computerId,
          );
          throw new Error("Session event subscription closed.");
        } catch (caught: unknown) {
          closed = true;
          window.clearTimeout(stabilityTimer);
          batcher?.cancel();
          const error = reconciliationError ?? caught;
          if (disposed || (error instanceof Error && error.name === "AbortError")) return;
          useAppStore.getState().setStreamMeta(sessionId, { observationConnected: false });
          queueRef.current?.onDisconnect();
          let subscriptionError = error;
          const cursorExpired = error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.EventCursorExpired;
          const lagged = error instanceof TalosStreamTerminatedError && error.reason === "lagged";
          if (cursorExpired || lagged) {
            if (cursorExpired && subscriptionCursor !== undefined) expiredCursors.add(subscriptionCursor);
            try {
              const [current, loadedHistory] = await Promise.all([
                readCurrentTurn(), historyOptionsRef.current.reloadHistory(),
              ]);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              const history = await reconcileHistory(current, loadedHistory);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              const recovery = applyTimelineRecoverySnapshot({
                sessionId, generationScopeKey, current, history, rejectedCursor: subscriptionCursor, cursorExpired, expiredCursors,
              });
              subscriptionCursor = recovery.cursor;
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              await onTerminalTurnRef.current?.();
              if (!recovery.progressed) await delayReconnect();
              continue;
            } catch (recoveryError: unknown) {
              subscriptionError = recoveryError;
            }
          }
          if (subscriptionError instanceof TalosApiError && subscriptionError.code === AppProtocol.ErrorCode.SessionHeld) {
            useAppStore.getState().setStreamError(sessionId, userVisibleError(subscriptionError, "Session is held by another owner."));
            return;
          }
          timelineDisconnected(sessionId, userVisibleError(subscriptionError, "Session event subscription failed."));
          await delayReconnect();
        }
      }
    };

    void subscribe();
    const stopSubscription = () => {
      if (disposed) return;
      disposed = true;
      if (connectionScope(useAppStore.getState().connection) === scope) useAppStore.getState().setStreamMeta(sessionId, { observationConnected: false });
      batcher?.cancel();
      controller.abort();
      queueRef.current?.onDisconnect();
      window.clearTimeout(stabilityTimer);
      window.clearTimeout(reconnectTimer);
      finishReconnectDelay?.();
    };
    stopSubscriptionRef.current = stopSubscription;
    return () => {
      stopSubscription();
      if (stopSubscriptionRef.current === stopSubscription) stopSubscriptionRef.current = undefined;
    };
  }, [scope, enabled, retryGeneration, sessionGeneration, generationScopeKey, sessionId, computerId, routeComputerId, historyGeneration]);

  return {
    retryTimeline: () => { stopSubscriptionRef.current?.(); setRetryGeneration((generation) => generation + 1); },
  };
}
