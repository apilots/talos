import { useEffect, useRef, useState } from "react";
import { AppProtocol, TalosApiError, TalosStreamTerminatedError, type SessionActiveTurnResponse, type SessionHistoryResponse, type TimelineActiveTurn } from "@talos/sdk-browser";

import { getActiveTurn, subscribeTimelineEvents } from "../api";
import { applyStreamEventBatch, restoreActiveTurn, clearInactiveTurnSnapshot } from "../stream-events";
import type { useSessionMessageQueue } from "./useSessionMessageQueue";
import { useConnectionKey } from "./useChatQueries";
import { connectionScope } from "@/shared/store/connection-scope";
import { useAppStore } from "@/shared/store/app-store";
import { userVisibleError } from "@/shared/i18n/apiErrorMessage";

import { createTimelineEventBatcher } from "../timeline-event-batcher";
import { getSessionGeneration, readProtocolHistoryGeneration, type CompletionSideEffect } from "./sessionStreamingLedger";

const RECONNECT_DELAY_MS = 2_000;
const EVENT_CURSOR_EXPIRED_CODE = AppProtocol.ErrorCode.EventCursorExpired;

export function useSessionTimelineEvents(
  sessionId: string,
  afterEventId: string | undefined,
  enabled: boolean,
  onTerminalTurn: (() => void | Promise<void>) | undefined,
  queue: Pick<ReturnType<typeof useSessionMessageQueue>, "onOpen" | "onDisconnect" | "onMessageQueueChanged"> | undefined,
  historyOptions: {
    onCompletedTurn?: (turn: SessionHistoryResponse["data"][number], eventId: string) => void;
    /** Invoked ONLY on live turn completion/failure; silent replays, resyncs, and resets never trigger this. */
    onLiveTurnCompleted?: (effect: CompletionSideEffect) => void;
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
  const stopSubscriptionRef = useRef<(() => void) | undefined>(undefined);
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
    if (!enabled) {
      return;
    }
    const readCurrentTurn = () => computerId ? getActiveTurn(sessionId, computerId) : getActiveTurn(sessionId);
    const subscriptionGeneration = getSessionGeneration(sessionId);
    let disposed = false;
    let controller = new AbortController();
    let reconnectTimer: number | undefined;
    let finishReconnectDelay: (() => void) | undefined;
    let batcher: ReturnType<typeof createTimelineEventBatcher> | undefined;
    const isCurrentSubscription = (signal?: AbortSignal) =>
      !disposed && !signal?.aborted && connectionScope(useAppStore.getState().connection) === scope && getSessionGeneration(sessionId) === subscriptionGeneration;
    const stream = useAppStore.getState().streams[sessionId];
    const stableEventSeq = historyOptionsRef.current.stableEventSeq;
    let subscriptionCursor = (stream?.lastEventSeq ?? 0) >= stableEventSeq
      ? stream?.lastEventId ?? afterEventIdRef.current
      : afterEventIdRef.current;

    const initialState = historyOptionsRef.current.activeTurnState;
    const initialSnapshot = initialState?.activeTurn;
    const initialGeneration = readProtocolHistoryGeneration(initialState);
    if (initialSnapshot && stream?.activeTurnId === initialSnapshot.identity.turnId) {
      restoreActiveTurn(sessionId, initialSnapshot, initialGeneration);
    }
    // A cached idle query must not rewind an already committed local stream.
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
        (value.data.at(-1)?.completedEventSeq ?? 0) >= current.lastCompletedEventSeq;
      if (!coversCompleted(history)) {
        // Only independent reads that straddle a completion need another read.
        history = await historyOptionsRef.current.reloadHistory();
        if (!coversCompleted(history)) throw new Error("Session history does not cover the running Turn read.");
      }
      return history;
    };
    const subscribe = async () => {
      for (let attempt = 0; !disposed; attempt += 1) {
        const subscriptionController = new AbortController();
        controller = subscriptionController;
        if (attempt > 0 && useAppStore.getState().streams[sessionId]?.isStreaming) {
          useAppStore.getState().setStreamMeta(sessionId, {
            connectionState: "reconnecting",
            reconnectAttempt: attempt,
            showReconnectControls: false,
          });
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
              restoreActiveTurn(sessionId, initialSnapshot, initialGeneration);
              subscriptionCursor = initialSnapshot.lastEventId;
            }
            needsBootstrap = false;
          }
          const completedBeforeSubscription = historyOptionsRef.current.history?.data.at(-1)?.completedEventSeq ?? 0;
          const attemptBatcher = createTimelineEventBatcher((events) => {
            if (!isCurrentSubscription(subscriptionController.signal)) return events.length;
            const accepted = events.filter((event) => {
              const eventGen = readProtocolHistoryGeneration(event);
              return (eventGen === undefined || eventGen >= subscriptionGeneration) && event.eventSeq > historyOptionsRef.current.stableEventSeq;
            });
            const consumed = applyStreamEventBatch(
              sessionId, accepted, 8,
              (turn, eventId) => historyOptionsRef.current.onCompletedTurn?.(turn, eventId),
              { historyGeneration: subscriptionGeneration, source: "live", onLiveTurnCompleted: (effect) => historyOptionsRef.current.onLiveTurnCompleted?.(effect) },
            );
            const applied = accepted.slice(0, consumed);
            const last = applied.at(-1);
            if (last) {
              const current = useAppStore.getState().streams[sessionId];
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
            // Filtered stable history events need no state mutation.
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
                if (!isCurrentSubscription(subscriptionController.signal)) return;
                useAppStore.getState().setStreamMeta(sessionId, { observationConnected: true });
                queueRef.current?.onOpen((error) => {
                  if (!isCurrentSubscription(subscriptionController.signal)) return;
                  reconciliationError = error;
                  subscriptionController.abort();
                });
                // Skill registration can bind provenance after the initial read,
                // without advancing the canonical event offset.
                void (async () => {
                  await Promise.all([
                    // Definitions must not wait for the full running-Turn read.
                    onTerminalTurnRef.current?.(),
                    readCurrentTurn().then(async (current) => {
                      if (!isCurrentSubscription(subscriptionController.signal)) return;
                      const currentGen = readProtocolHistoryGeneration(current);
                      if (currentGen !== undefined && currentGen < subscriptionGeneration) return;
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                      // Replay may already have cached a terminal without its product provenance.
                      if (current.lastCompletedEventSeq > completedBeforeSubscription) await historyOptionsRef.current.reloadHistory();
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onActiveTurnChanged: (notice) => {
                if (!isCurrentSubscription(subscriptionController.signal)) return;
                // Ordered Agent events own execution content; metadata cannot reset queued events.
                const active = notice.state.activeTurn;
                if (active?.identity.sessionId === sessionId) {
                  const store = useAppStore.getState();
                  const stream = store.streams[sessionId];
                  if (stream?.activeTurnId === active.identity.turnId) {
                    if (active.cancellationRequested || active.state === "cancelling") {
                      store.setStreamMeta(sessionId, { connectionState: "cancelling" });
                    } else if (stream.connectionState === "cancelling") {
                      store.setStreamMeta(sessionId, { connectionState: "detached" });
                    }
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
                      const currentGen = readProtocolHistoryGeneration(current);
                      if (currentGen !== undefined && currentGen < subscriptionGeneration) return;
                      if (current.activeTurn) bindActiveMetadata(current.activeTurn);
                    }),
                  ]);
                })().catch((error) => { reconciliationError = error; subscriptionController.abort(); });
              },
              onMessageQueueChanged: (change) => queueRef.current?.onMessageQueueChanged(change),
            },
            computerId,
          );
          throw new Error("Session event subscription closed.");
        } catch (caught: unknown) {
          batcher?.cancel();
          const error = reconciliationError ?? caught;
          if (disposed || (error instanceof Error && error.name === "AbortError")) {
            return;
          }
          useAppStore.getState().setStreamMeta(sessionId, { observationConnected: false });
          queueRef.current?.onDisconnect();
          let subscriptionError = error;
          const cursorExpired = error instanceof TalosApiError && error.code === EVENT_CURSOR_EXPIRED_CODE;
          const lagged = error instanceof TalosStreamTerminatedError && error.reason === "lagged";
          if (cursorExpired || lagged) {
            try {
              const [current, loadedHistory] = await Promise.all([
                readCurrentTurn(), historyOptionsRef.current.reloadHistory(),
              ]);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              const history = await reconcileHistory(current, loadedHistory);
              if (!isCurrentSubscription(subscriptionController.signal)) return;
              // Silent resync: never emit live completion side effects.
              clearInactiveTurnSnapshot(sessionId, { force: true });
              useAppStore.getState().resetLiveResponse(sessionId, { clearNotices: true });
              subscriptionCursor = history.lastStableEventId ?? undefined;
              useAppStore.getState().setStreamMeta(sessionId, {
                pendingPlacementNotices: undefined,
                pendingAutomationInputs: undefined,
                lastEventId: subscriptionCursor,
                lastEventSeq: history.data.at(-1)?.completedEventSeq ?? 0,
                lastSequence: undefined,
              });
              if (current.activeTurn && !history.data.some((turn) => turn.identity.turnId === current.activeTurn?.identity.turnId)) {
                restoreActiveTurn(sessionId, current.activeTurn, readProtocolHistoryGeneration(current));
                subscriptionCursor = current.activeTurn.lastEventId;
              }
              await onTerminalTurnRef.current?.();
              continue;
            } catch (recoveryError: unknown) {
              subscriptionError = recoveryError;
            }
          }
          if (subscriptionError instanceof TalosApiError && subscriptionError.code === AppProtocol.ErrorCode.SessionHeld) {
            useAppStore.getState().setStreamError(sessionId, userVisibleError(subscriptionError, "Session is held by another owner."));
            return;
          }
          const exhausted = attempt >= 3;
          const state = useAppStore.getState();
          state.setStreamError(sessionId, userVisibleError(subscriptionError, "Session event subscription failed."));
          if (state.streams[sessionId]?.isStreaming) {
            state.setStreamMeta(sessionId, { connectionState: "detached", reconnectAttempt: attempt + 1, showReconnectControls: exhausted });
          }
          await new Promise<void>((resolve) => {
            finishReconnectDelay = resolve;
            reconnectTimer = window.setTimeout(() => { finishReconnectDelay = undefined; resolve(); }, RECONNECT_DELAY_MS);
          });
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
      if (reconnectTimer !== undefined) window.clearTimeout(reconnectTimer);
      finishReconnectDelay?.();
    };
    stopSubscriptionRef.current = stopSubscription;
    return () => {
      stopSubscription();
      if (stopSubscriptionRef.current === stopSubscription) stopSubscriptionRef.current = undefined;
    };
  }, [scope, enabled, retryGeneration, sessionId, computerId]);

  return {
    retryTimeline: () => { stopSubscriptionRef.current?.(); setRetryGeneration((generation) => generation + 1); },
  };
}
